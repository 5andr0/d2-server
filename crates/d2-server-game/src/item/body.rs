//! Move items between the cursor, storage and equipment. Queue updates in insertion order. After
//! sending them, [`Loot::end_frame`] clears old body locations and deletes removed items.
//!
//! The area synchronizes item stats before validating weapon skills. Belt overflow goes to
//! inventory or the ground. Trade placements require a player interaction and update the offer
//! after placement.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::equip::{Wearer, body, check_equip_requirements, equip_action, find_best_body_loc};
use super::generate::{Item, PAGE_NONE, flag, mode};
use super::ground::Loot;
use super::pickup::{InteractTarget, Inventory, PAGE_INVENTORY, Status, UNIT_PLAYER, UPDATE_EQUIPPED, UPDATE_PUT_IN_CONTAINER, Update, find_grid_position, page_cells};
use super::serialize::{self, action};
use super::skill_use::Gear;
use super::stack::current;
use super::stats::{equipped_weapon, update_primary_weapon, usable};
use super::tables::{ItemTables, item_type};
use crate::egress::frame::{self, Game};
use crate::path::CollisionMap;

/// Flags for added, taken and broken items.
pub(crate) const FLAG_ADDED: u32 = 0x40;
pub(crate) const FLAG_TAKEN: u32 = 0x80;
pub(crate) const FLAG_BROKEN: u32 = 0x100;
/// Restored item flag.
pub(crate) const FLAG_RESTORED: u32 = 0x200;
/// Sound played when an item breaks.
const SOUND_PERIODIC_STATS: u16 = 9;

/// A reload without an item command sends 0x7D for broken (0x100) or restored (0x200) items. The
/// broken flag survives update cleanup, so later reloads repeat the notice. Observers see it only
/// for equipped items.
pub(crate) fn set_item_broken_packet(item: &Item, update: Update, owner: (u8, u32), own: bool) -> Option<Vec<u8>> {
    let message = set_item_broken_message(item, update, owner)?;
    if !own && item.mode != mode::EQUIPMENT {
        return Some(Vec::new());
    }
    Some(ServerMessage::SetItemState(message).encode())
}

/// The owner's 0x7D of [`set_item_broken_packet`].
pub(crate) fn set_item_broken_message(item: &Item, update: Update, owner: (u8, u32)) -> Option<s2c::SetItemState> {
    if update != Update::UnitEx(action::UPDATE_STATS) {
        return None;
    }
    let state = if item.flags & FLAG_BROKEN != 0 {
        FLAG_BROKEN
    } else if item.flags & FLAG_RESTORED != 0 {
        FLAG_RESTORED
    } else {
        return None;
    };
    // Both fields carry the selected flag's mask for these notices.
    Some(s2c::SetItemState { unit_type: owner.0, unit_id: owner.1, item_id: item.guid, flag: state, set: state })
}
/// Durability stat ID.
const STAT_DURABILITY: u32 = 72;

/// Unequip (0x9D action 8).
pub(crate) const UPDATE_TAKEN: Update = Update::UnitEx(action::UNEQUIP);
/// Swap the opposite item (0x9D action 7).
pub(crate) const UPDATE_EXCHANGE_OPPOSITE: Update = Update::UnitEx(action::EXCHANGE_OPPOSITE);
/// Swap equipped items (0x9D action 9).
pub(crate) const UPDATE_EXCHANGE: Update = Update::UnitEx(action::SWAP_BODY_ITEM);
/// Move to a body slot (0x9D action 0x14).
pub(crate) const UPDATE_MOVED_TO_BODY_LOC: Update = Update::UnitEx(action::MOVE_TO_BODYLOC);
/// Automatically unequip (0x9D action 0x11).
pub(crate) const UPDATE_AUTO_UNEQUIP: Update = Update::UnitEx(action::AUTO_UNEQUIP);
/// Switch weapons (0x9D action 0x17).
pub(crate) const UPDATE_WEAPON_SWITCH: Update = Update::UnitEx(action::WEAPON_SWITCH);
/// Strength and dexterity stat IDs for equipment requirements.
const STAT_STRENGTH: u32 = 0;
const STAT_DEXTERITY: u32 = 2;
/// Sound for unmet requirements.
const SOUND_REQUIREMENTS: u16 = 0x14;

/// Clear the previous slot after sending a removal, automatic unequip or the taken half of an
/// exchange.
pub(crate) fn clears_body_loc(update: Update, flags: u32) -> bool {
    update == UPDATE_TAKEN || update == UPDATE_AUTO_UNEQUIP || (update == UPDATE_EXCHANGE && flags & FLAG_TAKEN != 0)
}

/// Check for socket fillers.
pub(super) fn has_socketed(item: &Item) -> bool {
    !item.socketed.is_empty()
}

/// Equipment changes after depleting an ammunition or throwing stack.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Depleted {
    /// First unbroken replacement of the same class.
    pub(crate) reloaded: Option<u32>,
    /// Remembered weapon equipped after a throw.
    pub(crate) reequipped: Option<u32>,
}

impl Item {
    /// Equipment uses a single row of cells indexed by body location. The position
    /// survives removal so the cursor update still describes the vacated cell.
    pub(crate) fn place_on_body(&mut self, loc: u8) {
        self.mode = mode::EQUIPMENT;
        self.page = PAGE_NONE;
        self.body_loc = loc;
        self.pos = (i32::from(loc), 0);
    }
}

impl Inventory {
    /// A failed recheck after detaching equipment is audible to nearby players.
    fn requirements_sound(&mut self) {
        self.sound = Some(SOUND_REQUIREMENTS);
        self.sound_to_room = !self.native;
    }

    /// Keep an item's queue position and send only its latest command.
    pub(crate) fn upsert(&mut self, guid: u32, update: Update) {
        match self.updates.iter_mut().find(|(g, _)| *g == guid) {
            Some(entry) => entry.1 = update,
            None => self.updates.push((guid, update)),
        }
        self.refresh = true;
    }

    /// Classic pickup and container commands keep their place in the owner's update list
    /// even when the item reaches the ground before the client pass.
    fn prepare_drop(&mut self, guid: u32) {
        let native = self.native;
        self.updates.retain(|&(g, update)| g != guid || (!native && update.survives_drop()));
    }

    pub(super) fn position(&self, guid: u32) -> Option<usize> {
        self.items.iter().position(|i| i.guid == guid)
    }

    /// Find the item occupying a body slot.
    pub(crate) fn at_body_loc(&self, loc: u8) -> Option<usize> {
        self.items.iter().position(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc)
    }

    /// Item currently on the cursor.
    pub(crate) fn hand_item(&self) -> Option<usize> {
        self.items.iter().position(|i| i.mode == mode::CURSOR)
    }

    /// Clear a departing primary weapon's ID. Any enabled, unbroken item in the opposite arm can
    /// become primary.
    pub(crate) fn swap_primary_weapon_on_removal(&mut self, tables: &ItemTables, item: &Item) {
        if !tables.is_a(item.class_id, item_type::WEAPON) {
            return;
        }
        if self.primary_weapon == Some(item.guid) {
            self.primary_weapon = None;
        }
        let other = match item.body_loc {
            body::RIGHT_ARM => body::LEFT_ARM,
            body::LEFT_ARM => body::RIGHT_ARM,
            _ => return,
        };
        if let Some(i) = self.at_body_loc(other)
            && usable(&self.items[i])
        {
            self.primary_weapon = Some(self.items[i].guid);
        }
    }

    /// Weapon ID to remember for later re-equipping.
    fn remember_equipped_weapon(&mut self, tables: &ItemTables) {
        if let Some(weapon) = equipped_weapon(tables, &self.items, self.primary_weapon) {
            self.weapon_guid = Some(weapon.guid);
        }
    }

    /// The entire footprint must fit in empty cells on the item's page.
    pub(crate) fn grid_fits(&self, tables: &ItemTables, grid: (usize, usize), item: &Item, at: (i32, i32)) -> bool {
        let Some(row) = tables.item(item.class_id) else { return false };
        let (w, h) = (i32::from(row.inv_width()), i32::from(row.inv_height()));
        if w <= 0 || h <= 0 || at.0 < 0 || at.1 < 0 || at.0 + w > grid.0 as i32 || at.1 + h > grid.1 as i32 {
            return false;
        }
        !self.items.iter().filter(|i| i.mode == mode::CONTAINER && i.page == item.page && i.guid != item.guid).any(|other| {
            let Some(r) = tables.item(other.class_id) else { return false };
            let (ow, oh) = (i32::from(r.inv_width()), i32::from(r.inv_height()));
            at.0 < other.pos.0 + ow && other.pos.0 < at.0 + w && at.1 < other.pos.1 + oh && other.pos.1 < at.1 + h
        })
    }
}

/// Observers receive body actions and equipped item updates (0x15). Only the owner receives 0x9C
/// actions.
pub(crate) fn observer_item_packets(tables: &ItemTables, inventory: &Inventory, owner: (u8, u32)) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    if !inventory.refresh {
        return packets;
    }
    let gear = Gear::of(tables, inventory, inventory.class_id.unwrap_or(-1));
    // Send updates in insertion order.
    for &(guid, update) in &inventory.updates {
        let Update::UnitEx(item_action) = update else { continue };
        let Some(item) = inventory.items.iter().chain(&inventory.removed).find(|i| i.guid == guid) else { continue };
        if let Some(packet) = set_item_broken_packet(item, update, owner, false) {
            packets.extend((!packet.is_empty()).then_some(packet));
            continue;
        }
        // Container and cursor actions are private to the owner.
        let observer_visible = matches!(
            item_action,
            action::EQUIP
                | action::EXCHANGE_OPPOSITE
                | action::UNEQUIP
                | action::SWAP_BODY_ITEM
                | action::WEAPON_SWITCH
                | action::AUTO_UNEQUIP
                | action::MOVE_TO_BODYLOC
        ) || (item_action == action::UPDATE_STATS && item.mode == mode::EQUIPMENT);
        if !observer_visible {
            continue;
        }
        packets.extend(body_item_packets(&gear, owner, item, item_action));
    }
    packets
}

/// Send active body slots in placement order. Swapped weapons belong to a different grid.
pub(crate) fn monster_body_packets(tables: &ItemTables, items: &[Item], class_id: i32, guid: u32) -> Vec<Vec<u8>> {
    let primary = super::stats::monster_primary_weapon(tables, items);
    let gear = Gear { tables, items, class_id, primary, skills: &[] };
    let owner = (super::statlist::unit_type::MONSTER, guid);
    items.iter()
        .filter(|item| item.mode == mode::EQUIPMENT && item.body_loc < body::SWAP_RIGHT)
        .flat_map(|item| body_item_packets(&gear, owner, item, action::EQUIP))
        .collect()
}

/// Send the body action with the item's arm component, then its socket fillers.
fn body_item_packets(gear: &Gear<'_>, owner: (u8, u32), item: &Item, item_action: u8) -> Vec<Vec<u8>> {
    let Some(mut message) = serialize::item_unit_message(gear.tables, item, item_action, 0, owner) else { return Vec::new() };
    let dual = if owner.0 == UNIT_PLAYER {
        super::stats::can_dual_wield(gear.class_id)
    } else {
        super::stats::monster_can_dual_wield(gear.class_id)
    };
    if let Some(component) = super::stats::item_component(gear.tables, gear.items, gear.primary, dual, item) {
        message.component = component;
    }
    let mut packets = vec![ServerMessage::ItemOwned(message).encode()];
    if let Some(children) = serialize::socketed_item_packets(gear.tables, item, 0) {
        packets.extend(children);
    }
    packets
}

pub(crate) struct BodyExchange {
    old_guid: u32,
    old_flags: u32,
    item: Item,
    loc: u8,
}

impl BodyExchange {
    /// Suppress the outgoing bonuses without publishing a change of slot or cursor.
    pub(crate) fn detach(&self, inventory: &mut Inventory) {
        let index = inventory.position(self.old_guid).expect("body item");
        inventory.items[index].flags |= flag::DISABLED;
    }
}

impl Loot {
    /// [`observer_item_packets`] of `client`'s player for another client, then 0x47 and 0x48
    /// when the inventory refreshes and `combat_refresh` (the player combat's own 0x47/0x48 of
    /// this unit) does not already send them.
    pub(crate) fn observer_packets(&self, client: usize, player_guid: u32, combat_refresh: bool) -> Vec<Vec<u8>> {
        let Some(inventory) = self.inventories.iter().find(|i| i.client == client) else { return Vec::new() };
        let mut packets = observer_item_packets(&self.data.tables, inventory, (UNIT_PLAYER, player_guid));
        if inventory.refresh && !combat_refresh {
            for opcode in [0x47u8, 0x48] {
                let mut p = vec![opcode, UNIT_PLAYER, 0];
                p.extend_from_slice(&player_guid.to_le_bytes());
                p.extend_from_slice(&[0, 0, 0, 0]);
                packets.push(p);
            }
        }
        packets
    }

    /// Reveal the active body grid in inventory order. The alternate arms stay private
    /// until the player switches weapon sets.
    pub(crate) fn all_items_for_observer(&self, client: usize, player_guid: u32) -> Vec<Vec<u8>> {
        let Some(inventory) = self.inventories.iter().find(|i| i.client == client) else { return Vec::new() };
        let gear = Gear::of(&self.data.tables, inventory, inventory.class_id.unwrap_or(-1));
        inventory
            .items
            .iter()
            .filter(|item| item.mode == mode::EQUIPMENT && item.body_loc < body::SWAP_RIGHT)
            .flat_map(|item| body_item_packets(&gear, (UNIT_PLAYER, player_guid), item, action::EQUIP))
            .collect()
    }

    /// Validate weapon skills after the area applies the changed equipment stats.
    fn validate_weapon_skills(&mut self, client: usize, _guid: u32) {
        self.inventory(client).validate_skills = true;
    }

    /// Empty slots above the remaining belt capacity, using belts.txt row 2 without a belt. Send
    /// the owner 0x9C action 0x0F for each removal. Items that fit in inventory update skills and
    /// send action 4. Queue the rest in [`Inventory::ground_drops`].
    pub(crate) fn remove_item_from_belt(&mut self, client: usize, belt: Option<&Item>) {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let line = belt.and_then(|b| tables.item(b.class_id)).map_or(super::pickup::NO_BELT_ROW, |r| usize::from(r.belt()));
        let boxes = i32::from(tables.belt_boxes.get(line).copied().unwrap_or(0));
        let mut unported = Vec::new();
        for slot in 0..super::pickup::BELT_CELLS as i32 {
            let inventory = self.inventory(client);
            if slot < boxes {
                continue;
            }
            let Some(index) = inventory.items.iter().position(|i| i.mode == mode::BELT && i.pos.0 == slot) else { continue };
            let mut item = inventory.items.remove(index);
            // Initialize the server flags.
            if let Some(packet) = serialize::item_packet(tables, &item, action::REMOVE_FROM_BELT, 0x20) {
                inventory.direct.push(packet);
            }
            // Move to cursor mode. Belt items have no attached player stats or states.
            item.mode = mode::CURSOR;
            item.page = PAGE_INVENTORY;
            inventory.send_stackable_usage_packets();
            let class_id = inventory.class_id.unwrap_or(-1);
            let grid = inventory.page_grid(tables, class_id, PAGE_INVENTORY);
            let spot = grid.and_then(|(w, h)| {
                let row = tables.item(item.class_id)?;
                let cells = page_cells(tables, inventory, PAGE_INVENTORY, usize::from(w), usize::from(h));
                find_grid_position(&cells, usize::from(w), usize::from(h), usize::from(row.inv_width()), usize::from(row.inv_height()))
            });
            let Some((x, y)) = spot else {
                // Dropped items stop contributing to carried stats.
                item.body_loc = 0;
                inventory.ground_drops.push(item);
                continue;
            };
            item.pos = (x as i32, y as i32);
            item.mode = mode::CONTAINER;
            item.body_loc = 0;
            if has_socketed(&item) {
                item.flags |= flag::RELOAD;
            }
            item.flags &= !flag::DISABLED;
            let guid = item.guid;
            let placed = item.clone();
            inventory.items.push(item);
            // Update item skills after placement.
            let player_guid = inventory.player_guid;
            inventory.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed, &mut unported);
            inventory.upsert(guid, UPDATE_PUT_IN_CONTAINER);
        }
        self.unported.extend(unported);
    }

    /// Return whether the item was taken and whether parameters were invalid. Move it to the cursor
    /// or defer deletion until after 0x9D action 8.
    pub(crate) fn take_item_from_body_loc(&mut self, client: usize, loc: u8, remove: bool) -> (bool, bool) {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        if inventory.hand_item().is_some() {
            return (false, false);
        }
        let Some(index) = inventory.at_body_loc(loc) else { return (false, false) };
        inventory.send_stackable_usage_packets();
        // Action 3 requires an occupied slot.
        let before = inventory.items[index].clone();
        inventory.swap_primary_weapon_on_removal(tables, &before);
        let mut item = inventory.items.remove(index);
        let guid = item.guid;
        let belt = item.item_type == item_type::BELT;
        if remove {
            item.flags |= flag::REMOVED;
        }
        // Recompute carried stats without this item.
        item.mode = mode::CURSOR;
        if has_socketed(&item) {
            item.flags |= flag::RELOAD;
        }
        item.flags &= !flag::DISABLED;
        let removed = if remove {
            let copy = item.clone();
            inventory.removed.push(item);
            Some(copy)
        } else {
            inventory.items.push(item);
            None
        };
        inventory.upsert(guid, UPDATE_TAKEN);
        if let Some(removed) = removed {
            self.cancel_item_replenish(&removed);
        }
        if belt {
            self.remove_item_from_belt(client, None);
        }
        self.validate_weapon_skills(client, guid);
        (true, false)
    }

    /// Equip a stored item that meets the slot requirements (0x9D action 0x14).
    pub(crate) fn equip_stored_item(&mut self, client: usize, guid: u32, loc: u8, wearer: &Wearer) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        inventory.send_stackable_usage_packets();
        let Some(index) = inventory.position(guid) else { return false };
        if inventory.items[index].mode != mode::CONTAINER {
            return false;
        }
        if !check_equip_requirements(tables, &inventory.items[index], &inventory.items[index].socketed, wearer, false)
            || !super::socket::can_wear(tables, &inventory.items[index], &inventory.items, &[])
        {
            return false;
        }
        if inventory.at_body_loc(loc).is_some() {
            // The destination must be empty.
            self.unported.push((guid, "ItemModeEquipStoredItem occupied body location (halt)"));
            return false;
        }
        let mut item = inventory.items.remove(index);
        item.place_on_body(loc);
        if has_socketed(&item) {
            item.flags |= flag::RELOAD;
        }
        item.flags &= !flag::DISABLED;
        let placed = item.clone();
        inventory.items.push(item);
        update_primary_weapon(tables, inventory, &placed);
        inventory.class_id = Some(wearer.class_id);
        inventory.upsert(guid, UPDATE_MOVED_TO_BODY_LOC);
        self.refresh_item_replenish(&placed, self.current_frame);
        self.validate_weapon_skills(client, guid);
        true
    }

    /// Return the remembered weapon from inventory to its preferred free slot. Clear the remembered
    /// ID even if placement fails.
    pub(crate) fn reequip_weapon_after_throw(&mut self, client: usize, wearer: &Wearer) -> Option<u32> {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let guid = inventory.weapon_guid?;
        let mut equipped = None;
        if let Some(index) = inventory.position(guid)
            && inventory.items[index].mode == mode::CONTAINER
            && inventory.items[index].page == PAGE_INVENTORY
        {
            let item = inventory.items[index].clone();
            let loc = find_best_body_loc(tables, &item, &inventory.items, wearer);
            if loc != 0 {
                if self.inventory(client).at_body_loc(loc).is_some() {
                    self.unported.push((guid, "PlayerModeReequipWeaponAfterThrow occupied body location (halt)"));
                } else if self.equip_stored_item(client, guid, loc, wearer) {
                    equipped = Some(guid);
                }
            }
        }
        self.inventory(client).weapon_guid = None;
        equipped
    }

    /// Only the first unbroken inventory match can replace the removed stack.
    pub(crate) fn reload_stack(&mut self, client: usize, loc: u8, class_id: i32, item_type: i32, wearer: &Wearer) -> Option<u32> {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let guid = inventory.items.iter().find(|i| {
            i.mode == mode::CONTAINER && i.page == PAGE_INVENTORY && i.class_id == class_id
                && tables.is_a(i.class_id, item_type) && i.flags & FLAG_BROKEN == 0
        })?.guid;
        (inventory.at_body_loc(loc).is_none() && self.equip_stored_item(client, guid, loc, wearer)).then_some(guid)
    }

    /// Check for a cursor item.
    pub(super) fn on_cursor(&mut self, client: usize, guid: u32) -> Option<usize> {
        let inventory = self.inventory(client);
        inventory.hand_item().filter(|&i| inventory.items[i].guid == guid)
    }

    /// A vanished interaction target cancels the move and clears the interaction. Players require
    /// trade validation and monsters require an active NPC state. Other targets pass. Without a
    /// target, check trade state only. Pending cutscenes are unmodeled.
    pub(crate) fn move_permission(&mut self, client: usize, guid: u32) -> bool {
        let inventory = self.inventory(client);
        match inventory.interact_target {
            InteractTarget::Missing => {
                inventory.interact = None;
                inventory.interact_target = InteractTarget::None;
                false
            }
            InteractTarget::Player => self.validate_and_initiate_trade(client, guid, true),
            InteractTarget::Monster { npc_state } => npc_state,
            // Non-player targets bypass trade validation.
            InteractTarget::Other => true,
            // Without an interaction, allow trade states through 4.
            InteractTarget::None => {
                if inventory.cutscene_pending {
                    false
                } else {
                    self.validate_and_initiate_trade(client, guid, false)
                }
            }
        }
    }

    /// Place the cursor item at `(x, y)` and send 0x9C action 4. Buffers 0 and 3 select inventory
    /// and cube. Stash (4) requires town and trade (2) requires a player interaction. Other buffers
    /// are invalid.
    pub(crate) fn item_to_inventory(&mut self, client: usize, player_guid: u32, class_id: i32, packet: &[u8], in_town: bool) -> Status {
        if packet.len() != 0x11 {
            return Status::BadParams;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("17-byte 0x18"));
        let (guid, x, y, buffer) = (word(1), word(5) as i32, word(9) as i32, word(13));
        let Some(index) = self.on_cursor(client, guid) else { return Status::BadTarget };
        match buffer {
            0 | 3 => {}
            4 if in_town => {}
            4 => return Status::BadParams,
            2 if self.inventory(client).interact_target == InteractTarget::Player => {}
            2 => return Status::BadParams,
            _ => return Status::BadData,
        }
        let page = buffer as u8;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let Some((width, height)) = self.inventory(client).page_grid(tables, class_id, page) else {
            self.unported.push((guid, "inventory record of the player class"));
            return Status::BadParams;
        };
        let inventory = self.inventory(client);
        inventory.send_stackable_usage_packets();
        let at = (x.max(0), y.max(0));
        let mut item = inventory.items.remove(index);
        item.page = page;
        if !inventory.grid_fits(tables, (usize::from(width), usize::from(height)), &item, at) {
            item.page = PAGE_NONE;
            inventory.items.insert(index, item);
            return Status::BadParams;
        }
        item.pos = at;
        item.mode = mode::CONTAINER;
        // Only a reported unequip clears the old arm during cleanup. Storing
        // the cursor item from an indirect exchange preserves that location.
        if inventory.native {
            item.body_loc = 0;
        }
        if has_socketed(&item) {
            item.flags |= flag::RELOAD;
        }
        item.flags &= !flag::DISABLED;
        let placed = item.clone();
        inventory.items.push(item);
        // Stash placement skips item skill updates.
        let mut unported = Vec::new();
        if page != 4 {
            inventory.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed, &mut unported);
        }
        inventory.upsert(guid, UPDATE_PUT_IN_CONTAINER);
        // Update the trade offer after queuing the placement.
        if page == super::trade::PAGE_TRADE_OWN {
            inventory.trade.requests.push(super::trade::TradeRequest::Add(guid));
        }
        self.unported.extend(unported);
        Status::Ok
    }

    /// Equip the cursor item in an empty slot after remembering the weapon ID (0x9D action 6).
    pub(crate) fn equip_item(&mut self, client: usize, wearer: &Wearer, packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x1A"));
        let loc = packet[5];
        let Some(index) = self.on_cursor(client, guid) else { return Status::BadTarget };
        if !(1..=10).contains(&loc) {
            return Status::BadData;
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        inventory.send_stackable_usage_packets();
        let item = inventory.items[index].clone();
        if equip_action(tables, loc, &item, &inventory.items, wearer) != 1 {
            return Status::Ok;
        }
        if !check_equip_requirements(tables, &item, &item.socketed, wearer, false) {
            return Status::BadParams;
        }
        inventory.remember_equipped_weapon(tables);
        let mut item = inventory.items.remove(index);
        item.place_on_body(loc);
        item.flags |= flag::RELOAD;
        item.flags &= !flag::DISABLED;
        let placed = item.clone();
        inventory.items.push(item);
        update_primary_weapon(tables, inventory, &placed);
        inventory.class_id = Some(wearer.class_id);
        inventory.upsert(guid, UPDATE_EQUIPPED);
        self.refresh_item_replenish(&placed, self.current_frame);
        self.validate_weapon_skills(client, guid);
        Status::Ok
    }

    pub(crate) fn begin_opposite_exchange(&mut self, client: usize, wearer: &Wearer, packet: &[u8]) -> Result<BodyExchange, Status> {
        if packet.len() != 9 {
            return Err(Status::BadParams);
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x1B"));
        let loc = packet[5];
        let Some(index) = self.on_cursor(client, guid) else { return Err(Status::BadTarget) };
        if !(1..=10).contains(&loc) {
            return Err(Status::BadData);
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        inventory.send_stackable_usage_packets();
        let opposite = match loc {
            body::LEFT_ARM => body::RIGHT_ARM,
            body::RIGHT_ARM => body::LEFT_ARM,
            _ => return Err(Status::BadParams),
        };
        let Some(other_index) = inventory.at_body_loc(opposite) else { return Err(Status::BadParams) };
        let item = inventory.items[index].clone();
        if equip_action(tables, loc, &item, &inventory.items, wearer) != 2 {
            return Err(Status::BadParams);
        }
        let old = &inventory.items[other_index];
        Ok(BodyExchange { old_guid: old.guid, old_flags: old.flags, item, loc })
    }

    /// The incompatible opposite arm item moves silently to the cursor. Only the
    /// incoming item sends an equipment update.
    pub(crate) fn equip_to_swap_slot(&mut self, client: usize, wearer: &Wearer, exchange: BodyExchange) -> Status {
        let BodyExchange { old_guid, old_flags, item, loc } = exchange;
        let guid = item.guid;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let other_index = inventory.position(old_guid).expect("opposite item");
        inventory.items[other_index].flags = old_flags;
        if !check_equip_requirements(tables, &item, &item.socketed, wearer, false) {
            inventory.requirements_sound();
            return Status::Ok;
        }
        inventory.remember_equipped_weapon(tables);
        let other = inventory.items[other_index].clone();
        inventory.swap_primary_weapon_on_removal(tables, &other);
        let mut other = inventory.items.remove(other_index);
        let other_guid = other.guid;
        let belt = other.item_type == item_type::BELT;
        // Only the incoming item announces the indirect swap. The opposite
        // item goes to the cursor without a separate unequip update.
        other.mode = mode::CURSOR;
        let index = inventory.position(guid).expect("cursor item");
        let mut item = inventory.items.remove(index);
        inventory.items.push(other);
        item.place_on_body(loc);
        item.flags |= flag::RELOAD;
        item.flags &= !flag::DISABLED;
        let placed = item.clone();
        inventory.items.push(item);
        update_primary_weapon(tables, inventory, &placed);
        inventory.class_id = Some(wearer.class_id);
        inventory.upsert(guid, UPDATE_EXCHANGE_OPPOSITE);
        if belt {
            let _ = other_guid;
            self.remove_item_from_belt(client, None);
        }
        self.refresh_item_replenish(&placed, self.current_frame);
        self.validate_weapon_skills(client, guid);
        Status::Ok
    }

    /// Move an equipped item to the cursor (0x9D action 8).
    pub(crate) fn unequip_to_cursor(&mut self, client: usize, packet: &[u8]) -> Status {
        if packet.len() != 3 {
            return Status::BadParams;
        }
        let loc = u16::from_le_bytes([packet[1], packet[2]]);
        if !(1..=10).contains(&loc) {
            return Status::BadData;
        }
        let guid = self.inventory(client).at_body_loc(loc as u8).map_or(0, |i| self.inventory(client).items[i].guid);
        // No equipped trade items to check here.
        if !self.move_permission(client, guid) {
            return Status::Ok;
        }
        let (taken, bad) = self.take_item_from_body_loc(client, loc as u8, false);
        if !taken && bad { Status::BadParams } else { Status::Ok }
    }

    /// Validate the occupied slot and the incoming item while the old bonuses still apply.
    pub(crate) fn begin_body_exchange(&mut self, client: usize, wearer: &Wearer, packet: &[u8]) -> Result<BodyExchange, Status> {
        if packet.len() != 9 {
            return Err(Status::BadParams);
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x1D"));
        let loc = packet[5];
        let Some(index) = self.on_cursor(client, guid) else { return Err(Status::BadTarget) };
        if !(1..=10).contains(&loc) {
            return Err(Status::BadData);
        }
        let Some(old_index) = self.inventory(client).at_body_loc(loc) else { return Err(Status::BadTarget) };
        let old_guid = self.inventory(client).items[old_index].guid;
        // No equipped trade items to check here.
        if !self.move_permission(client, old_guid) {
            return Err(Status::Ok);
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        inventory.send_stackable_usage_packets();
        let item = inventory.items[index].clone();
        if equip_action(tables, loc, &item, &inventory.items, wearer) != 5 {
            return Err(Status::Ok);
        }
        inventory.remember_equipped_weapon(tables);
        let old_flags = inventory.items[old_index].flags;
        Ok(BodyExchange { old_guid, old_flags, item, loc })
    }

    /// Check the incoming requirements again after detaching the old bonuses. On failure
    /// retain the original inventory and let the normal stat update reattach those bonuses.
    pub(crate) fn swap_body_item(&mut self, client: usize, wearer: &Wearer, exchange: BodyExchange) -> Status {
        let BodyExchange { old_guid, old_flags, item, loc } = exchange;
        let guid = item.guid;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let old_index = inventory.position(old_guid).expect("body item");
        inventory.items[old_index].flags = old_flags;
        if !check_equip_requirements(tables, &item, &item.socketed, wearer, false) {
            inventory.requirements_sound();
            return Status::Ok;
        }
        if item.item_type == item_type::BELT {
            // Empty excess slots before removing the old belt.
            self.remove_item_from_belt(client, Some(&item));
        }
        let inventory = self.inventory(client);
        let old_index = inventory.position(old_guid).expect("body item");
        let old = inventory.items[old_index].clone();
        inventory.swap_primary_weapon_on_removal(tables, &old);
        let mut old = inventory.items.remove(old_index);
        old.mode = mode::CURSOR;
        old.flags |= FLAG_TAKEN | flag::RELOAD;
        old.flags &= !flag::DISABLED;
        let index = inventory.position(guid).expect("cursor item");
        let mut item = inventory.items.remove(index);
        inventory.items.push(old);
        inventory.upsert(old_guid, UPDATE_EXCHANGE);
        item.place_on_body(loc);
        item.flags |= FLAG_ADDED | flag::RELOAD;
        item.flags &= !flag::DISABLED;
        let placed = item.clone();
        inventory.items.push(item);
        update_primary_weapon(tables, inventory, &placed);
        inventory.class_id = Some(wearer.class_id);
        inventory.upsert(guid, UPDATE_EXCHANGE);
        self.refresh_item_replenish(&placed, self.current_frame);
        self.validate_weapon_skills(client, guid);
        Status::Ok
    }

    /// Store the opposite arm item before checking whether the incoming weapon
    /// can still be equipped without the two outgoing bonuses.
    pub(crate) fn begin_two_hand_exchange(&mut self, client: usize, wearer: &mut Wearer, packet: &[u8], native: bool) -> Result<BodyExchange, Status> {
        if packet.len() != 9 {
            return Err(Status::BadParams);
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x1E"));
        let loc = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x1E"));
        if self.on_cursor(client, guid).is_none() {
            return Err(Status::BadTarget);
        }
        if loc.wrapping_sub(1) > 9 {
            return Err(Status::BadData);
        }
        let loc = loc as u8;
        if loc != body::RIGHT_ARM && loc != body::LEFT_ARM {
            return Err(Status::BadParams);
        }
        let Some(index) = self.inventory(client).at_body_loc(loc) else { return Err(Status::BadTarget) };
        let target_guid = self.inventory(client).items[index].guid;
        if !self.move_permission(client, target_guid) {
            return Err(Status::Ok);
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let Some(index) = inventory.position(guid) else { return Err(Status::Ok) };
        let item = inventory.items[index].clone();
        if item.mode != mode::CURSOR {
            return Err(Status::Ok);
        }
        if equip_action(tables, loc, &item, &inventory.items, wearer) != 7 || !check_equip_requirements(tables, &item, &item.socketed, wearer, false) {
            return Err(Status::Ok);
        }
        let class_id = inventory.class_id.unwrap_or(wearer.class_id);
        let grid = inventory.page_grid(tables, class_id, PAGE_INVENTORY);
        let opposite = if loc == body::LEFT_ARM { body::RIGHT_ARM } else { body::LEFT_ARM };
        // Find grid space for the opposite item.
        let spot = |inventory: &Inventory, other: &Item| {
            let (w, h) = grid?;
            let row = tables.item(other.class_id)?;
            let cells = page_cells(tables, inventory, PAGE_INVENTORY, usize::from(w), usize::from(h));
            find_grid_position(&cells, usize::from(w), usize::from(h), usize::from(row.inv_width()), usize::from(row.inv_height()))
        };
        let Some(other_index) = inventory.at_body_loc(opposite) else { return Err(Status::BadParams) };
        let destination = spot(inventory, &inventory.items[other_index]);
        // In classic, room for the opposite item is part of choosing the action.
        // Refusing it leaves pending scroll icons and both weapons untouched.
        if !native && destination.is_none() {
            return Err(Status::Ok);
        }
        inventory.send_stackable_usage_packets();
        let Some((x, y)) = destination else { return Err(Status::BadParams) };
        // Update the primary weapon before moving the opposite item into inventory.
        let other = inventory.items[other_index].clone();
        inventory.swap_primary_weapon_on_removal(tables, &other);
        let mut other = inventory.items.remove(other_index);
        // Native equipment uses its existing direct attribute adjustment.
        // Classic recomputes the attached bonuses after both items come off.
        if native {
            let sum = |i: &Item, stat: u32| current(i, stat) + i.socketed.iter().map(|c| current(c, stat)).sum::<i32>();
            let target = &inventory.items[inventory.position(target_guid).expect("equipped arm")];
            wearer.strength -= sum(&other, STAT_STRENGTH) + sum(target, STAT_STRENGTH);
            wearer.dexterity -= sum(&other, STAT_DEXTERITY) + sum(target, STAT_DEXTERITY);
        }
        let other_guid = other.guid;
        other.page = PAGE_INVENTORY;
        other.pos = (x as i32, y as i32);
        // The auto-unequip update still names the arm. Clear it during frame cleanup.
        if native {
            other.body_loc = 0;
        }
        other.mode = mode::CONTAINER;
        if has_socketed(&other) {
            other.flags |= flag::RELOAD;
        }
        other.flags &= !flag::DISABLED;
        other.flags |= flag::RELOAD;
        inventory.items.push(other);
        inventory.upsert(other_guid, UPDATE_AUTO_UNEQUIP);
        let target_index = inventory.position(target_guid).expect("equipped arm");
        let old_flags = inventory.items[target_index].flags;
        Ok(BodyExchange { old_guid: target_guid, old_flags, item, loc })
    }

    /// The opposite item stays in storage on failure. Restore the target bonuses
    /// and confirm that the attempted replacement remains on the cursor.
    pub(crate) fn equip_to_weapon_swap(&mut self, client: usize, wearer: &Wearer, exchange: BodyExchange, native: bool) -> Status {
        let BodyExchange { old_guid, old_flags, item, loc } = exchange;
        let guid = item.guid;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let target_index = inventory.position(old_guid).expect("equipped arm");
        inventory.items[target_index].flags = old_flags;
        if !check_equip_requirements(tables, &item, &item.socketed, wearer, false) {
            if !native {
                inventory.upsert(guid, Update::Ex(action::TO_CURSOR));
            }
            inventory.requirements_sound();
            inventory.refresh = true;
            return Status::Ok;
        }
        let target = inventory.items[target_index].clone();
        inventory.swap_primary_weapon_on_removal(tables, &target);
        let mut target = inventory.items.remove(target_index);
        let target_guid = target.guid;
        target.mode = mode::CURSOR;
        target.flags |= flag::RELOAD;
        target.flags &= !flag::DISABLED;
        let index = inventory.position(guid).expect("cursor item");
        let mut item = inventory.items.remove(index);
        inventory.items.push(target);
        inventory.upsert(target_guid, UPDATE_TAKEN);
        item.place_on_body(loc);
        item.flags |= flag::IGNORE | flag::RELOAD;
        item.flags &= !flag::DISABLED;
        let placed = item.clone();
        inventory.items.push(item);
        update_primary_weapon(tables, inventory, &placed);
        inventory.class_id = Some(wearer.class_id);
        inventory.upsert(guid, UPDATE_EQUIPPED);
        self.refresh_item_replenish(&placed, self.current_frame);
        self.validate_weapon_skills(client, guid);
        Status::Ok
    }

    /// Break the carried item, zero its durability and update the primary weapon. Stat
    /// synchronization excludes broken equipment and its set bonuses. Queue a reload without a
    /// command for the 0x7D notice and play sound 9. Return false if the item is missing.
    pub(crate) fn break_carried_item(&mut self, client: usize, guid: u32) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let inventory = self.inventory(client);
        let Some(index) = inventory.items.iter().position(|i| i.guid == guid) else { return false };
        inventory.items[index].flags |= FLAG_BROKEN;
        let item = inventory.items[index].clone();
        inventory.swap_primary_weapon_on_removal(&data.tables, &item);
        inventory.upsert(guid, Update::UnitEx(action::UPDATE_STATS));
        inventory.items[index].set(STAT_DURABILITY, 0);
        inventory.set_owner_sound(SOUND_PERIODIC_STATS);
        true
    }

    /// Set a carried item's stat after combat or replenishment.
    pub(crate) fn set_carried_stat(&mut self, client: usize, guid: u32, stat: u32, value: i32) {
        if let Some(item) = self.inventories.iter_mut().find(|i| i.client == client).and_then(|inv| inv.items.iter_mut().find(|i| i.guid == guid)) {
            item.set(stat, value);
        }
    }

    /// Drop the player's cursor item outside trade (0x17).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn drop_cursor_item(
        &mut self,
        map: &mut CollisionMap,
        client: usize,
        player_guid: u32,
        at: (i32, i32),
        room: Option<u32>,
        game: &mut Game,
        packet: &[u8],
    ) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("5-byte 0x17"));
        if self.on_cursor(client, guid).is_none() {
            return Status::BadTarget;
        }
        if self.inventory(client).interact_target == InteractTarget::Player {
            return Status::BadParams;
        }
        self.drop_item_from_player(map, client, player_guid, at, room, game, guid);
        Status::Ok
    }

    /// Clear spell cursors (0x3F each) and drop the hand item near the player. Keep it if placement
    /// fails. Attribute quest drops to the player and empty a dropped cube.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn drop_item_from_player(
        &mut self,
        map: &mut CollisionMap,
        client: usize,
        player_guid: u32,
        at: (i32, i32),
        room: Option<u32>,
        game: &mut Game,
        guid: u32,
    ) {
        self.inventory(client).send_stackable_usage_packets();
        let Some(index) = self.inventory(client).items.iter().position(|i| i.guid == guid && i.mode == mode::CURSOR) else { return };
        let Some(spot) = self.find_best_spot(map, room, at) else { return };
        let inventory = self.inventory(client);
        let mut item = inventory.items.remove(index);
        // The drop refreshes the ground item. Preserve any pending player refresh from earlier moves.
        inventory.prepare_drop(guid);
        if has_socketed(&item) {
            item.flags |= flag::RELOAD;
        }
        item.flags &= !flag::DISABLED;
        let cube = item.code == u32::from_le_bytes(*b"box ");
        // Emptying a cube records the cube page on the box itself. Each item
        // inside keeps the page it last left, including through re-placement.
        if cube && inventory.items.iter().any(|i| i.mode == mode::CONTAINER && i.page == super::cube::PAGE_CUBE) {
            item.previous_page = super::cube::PAGE_CUBE;
        }
        // The ground item joins its room before emptying the cube can link the
        // player. A player already linked by an earlier move keeps that position.
        self.link_treasure(guid, Some(frame::link_mark(game)));
        self.drop_item_at(map, Some(client), item, spot, game.frame);
        if cube {
            self.remove_items_from_cube(map, client, player_guid, at, room, game);
        }
    }

    /// After dropping the cube, remove its contents in list order with their previous pages.
    /// Place each in the first available inventory space or drop it near the player. An item
    /// without a valid drop spot remains unplaced.
    fn remove_items_from_cube(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, at: (i32, i32), room: Option<u32>, game: &mut Game) {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let guids: Vec<u32> = self
            .inventory(client)
            .items
            .iter()
            .filter(|i| i.mode == mode::CONTAINER && i.page == super::cube::PAGE_CUBE)
            .map(|i| i.guid)
            .collect();
        for guid in guids {
            let inventory = self.inventory(client);
            let Some(index) = inventory.position(guid) else { continue };
            let mut item = inventory.items.remove(index);
            item.page = item.previous_page;
            match serialize::item_unit_packet(tables, &item, action::REMOVE_FROM_CONTAINER, flag::REMOVED, (UNIT_PLAYER, player_guid)) {
                Some(packet) => inventory.direct.push(packet),
                None => self.unported.push((guid, "item serialization (0x9D remove from container)")),
            }
            let inventory = self.inventory(client);
            inventory.prepare_drop(guid);
            item.mode = mode::CURSOR;
            item.page = PAGE_INVENTORY;
            inventory.send_stackable_usage_packets();
            let grid = inventory.class_id.and_then(|class| inventory.page_grid(tables, class, PAGE_INVENTORY));
            let cell = grid.and_then(|(w, h)| {
                let (w, h) = (usize::from(w), usize::from(h));
                let row = tables.item(item.class_id)?;
                let cells = page_cells(tables, inventory, PAGE_INVENTORY, w, h);
                find_grid_position(&cells, w, h, usize::from(row.inv_width()), usize::from(row.inv_height()))
            });
            if let Some((x, y)) = cell {
                item.mode = mode::CONTAINER;
                item.pos = (x as i32, y as i32);
                if has_socketed(&item) {
                    item.flags |= flag::RELOAD;
                }
                item.flags &= !flag::DISABLED;
                let placed = item.clone();
                let mut unported = Vec::new();
                inventory.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed, &mut unported);
                inventory.items.push(item);
                inventory.upsert(guid, UPDATE_PUT_IN_CONTAINER);
                inventory.refresh = true;
                // Later contents that overflow onto the ground precede this refresh.
                frame::link_unit(game, client);
                self.unported.extend(unported);
                continue;
            }
            if grid.is_none() {
                self.unported.push((guid, "ItemModeRemoveItemsFromCube inventory grid of the player class"));
            }
            item.page = PAGE_NONE;
            if let Some(spot) = self.find_best_spot(map, room, at) {
                self.link_treasure(guid, Some(frame::link_mark(game)));
                self.drop_item_at(map, Some(client), item, spot, game.frame);
            }
        }
    }
}
