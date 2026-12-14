//! Move scrolls into books, place items in the cube, merge stacks and exchange cursor items with
//! storage and belt slots.

use super::belt_use::sort_belt_column;
use super::body::has_socketed;
use super::generate::{Item, PAGE_NONE, flag, mode, stat};
use super::ground::Loot;
use super::pickup::{
    BELT_CELLS, InteractTarget, PAGE_INVENTORY, Status, UNIT_PLAYER, UPDATE_PUT_IN_BELT, UPDATE_PUT_IN_CONTAINER, Update,
    find_grid_position, page_cells,
};
use super::serialize::{self, action};
use super::stack::{current, item_has_durability, max_stack, stackables_equal, update_item_stats};
use super::tables::{ItemTables, item_type};
use crate::path::CollisionMap;

/// Horadric Cube code (`"box "`, `0x20786f62`).
const CUBE_CODE: u32 = u32::from_le_bytes(*b"box ");
/// Trade grids (1 and 2), cube (3) and stash (4).
const PAGE_TRADE_OTHER: u8 = 1;
const PAGE_TRADE_OWN: u8 = 2;
const PAGE_CUBE: u8 = 3;
const PAGE_STASH: u8 = 4;
/// Maximum ground item distance along either axis.
const ACCESSIBLE_GROUND_RANGE: i32 = 10;
/// Refusal sound when trading with a cube outside inventory.
const SOUND_CUBE_TRADE_REFUSED: u16 = 0x13;

/// Six-byte hand removal message with unit type and ID.
pub(crate) fn destroy_hand_item_packet(player_guid: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(6);
    p.push(0x42);
    p.push(UNIT_PLAYER);
    p.extend_from_slice(&player_guid.to_le_bytes());
    p
}

/// Inventory full notification (40 bytes, message 0x5A, type 0x0E, color 1).
pub(crate) fn inventory_full_message_packet() -> Vec<u8> {
    let mut p = vec![0u8; 0x28];
    p[0] = 0x5A;
    p[1] = 0x0E;
    p[2] = 0x01;
    p
}

/// Belt items must be marked beltable and occupy one cell.
fn is_beltable_1x1(tables: &ItemTables, item: &Item) -> bool {
    tables.item_type_row(item.item_type).is_some_and(|t| t.beltable())
        && tables.item(item.class_id).is_some_and(|r| r.inv_width() == 1 && r.inv_height() == 1)
}

/// Where the player can access the item.
enum Accessible {
    Carried(usize),
    Ground(usize),
}

impl Loot {
    /// Check inventory and cursor before considering ground items within ten subtiles on each axis.
    fn check_accessible(&mut self, client: usize, player_pos: (i32, i32), guid: u32) -> Result<Accessible, Status> {
        if let Some(idx) = self.inventory(client).position(guid) {
            let m = self.inventory(client).items[idx].mode;
            if matches!(m, mode::CONTAINER | mode::EQUIPMENT | mode::BELT | mode::CURSOR) {
                return Ok(Accessible::Carried(idx));
            }
            return Err(Status::BadTarget);
        }
        if let Some(idx) = self.find(guid)
            && self.items[idx].item.mode == mode::GROUND
        {
            let pos = self.items[idx].item.pos;
            if (player_pos.0 - pos.0).abs() > ACCESSIBLE_GROUND_RANGE || (player_pos.1 - pos.1).abs() > ACCESSIBLE_GROUND_RANGE {
                return Err(Status::BadParams);
            }
            return Ok(Accessible::Ground(idx));
        }
        Err(Status::BadTarget)
    }

    /// Insert a matching scroll into a tome (0x29). Update quantity with 0x3E and the book skill
    /// with 0x22.
    pub(crate) fn scroll_into_book(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, player_pos: (i32, i32), packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let scroll_guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x29"));
        let book_guid = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x29"));
        let source = match self.check_accessible(client, player_pos, scroll_guid) {
            Ok(acc) => acc,
            Err(status) => return status,
        };
        // The book must be stored in this player's inventory.
        let Some(book_idx) = self
            .inventory(client)
            .position(book_guid)
            .filter(|&i| self.inventory(client).items[i].mode == mode::CONTAINER)
        else {
            return Status::BadTarget;
        };

        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        self.inventory(client).send_stackable_usage_packets();

        let scroll = match source {
            Accessible::Carried(idx) => self.inventory(client).items[idx].clone(),
            Accessible::Ground(idx) => self.items[idx].item.clone(),
        };
        if !matches!(scroll.mode, mode::GROUND | mode::CURSOR) || !tables.is_a(scroll.class_id, item_type::SCROLL) {
            return Status::BadParams;
        }
        let book = &self.inventory(client).items[book_idx];
        if book.mode != mode::CONTAINER || book.item_type != item_type::BOOK {
            return Status::BadParams;
        }
        // Scroll and tome subtype must match (suffix 0: 0 = Town Portal, 1 = Identify).
        if scroll.suffixes[0] != book.suffixes[0] {
            return Status::BadParams;
        }
        if current(book, stat::QUANTITY) >= max_stack(tables, book) {
            return Status::Ok;
        }

        // Clear the cursor with 0x42 or remove the scroll from the ground.
        match source {
            Accessible::Carried(_) => {
                let removed = {
                    let inv = self.inventory(client);
                    let removed = inv.position(scroll_guid).map(|pos| inv.items.remove(pos));
                    inv.updates.retain(|&(g, _)| g != scroll_guid);
                    inv.direct.push(destroy_hand_item_packet(player_guid));
                    removed
                };
                if let Some(removed) = removed {
                    self.cancel_item_replenish(&removed);
                }
            }
            Accessible::Ground(idx) => {
                let removed = self.take_from_ground(map, idx);
                self.cancel_item_replenish(&removed);
            }
        }

        let inv = self.inventory(client);
        let book_idx = inv.position(book_guid).expect("book still present");
        let target = &mut inv.items[book_idx];
        target.set(stat::QUANTITY, target.stat(stat::QUANTITY).wrapping_add(1));
        let qty = current(target, stat::QUANTITY);
        let book_clone = target.clone();
        inv.direct.push(update_item_stats(book_guid, true, stat::QUANTITY, qty as u32, 0));
        inv.update_book_skill_quantity(tables, player_guid, 1, &book_clone);
        Status::Ok
    }

    /// Place the cursor item in the first free cube space (0x2A). Reject nested cubes and full
    /// grids.
    pub(crate) fn item_to_cube(
        &mut self,
        client: usize,
        player_guid: u32,
        class_id: i32,
        player_pos: (i32, i32),
        packet: &[u8],
    ) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let cursor_guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x2A"));
        let cube_guid = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x2A"));
        let source = match self.check_accessible(client, player_pos, cursor_guid) {
            Ok(acc) => acc,
            Err(status) => return status,
        };
        let Some(cube_idx) = self
            .inventory(client)
            .position(cube_guid)
            .filter(|&i| self.inventory(client).items[i].mode == mode::CONTAINER)
        else {
            return Status::BadTarget;
        };

        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inv = self.inventory(client);
        inv.send_stackable_usage_packets();
        let cube = &inv.items[cube_idx];
        if cube.mode != mode::CONTAINER || cube.code != CUBE_CODE {
            return Status::BadParams;
        }
        if inv.interact_target == InteractTarget::Player && cube.page != PAGE_INVENTORY {
            inv.set_owner_sound(SOUND_CUBE_TRADE_REFUSED);
            return Status::Ok;
        }

        let cursor_idx = match source {
            Accessible::Carried(idx) => {
                if inv.items[idx].mode != mode::CURSOR {
                    return Status::BadParams;
                }
                idx
            }
            // A ground item passes the initial check but placement requires a cursor item. Report
            // success without moving it.
            Accessible::Ground(_) => return Status::Ok,
        };

        // Refuse nesting a Horadric Cube inside itself.
        if cursor_guid == cube_guid || inv.items[cursor_idx].code == CUBE_CODE {
            return Status::Ok;
        }

        let Some((width, height)) = inv.page_grid(tables, class_id, PAGE_CUBE) else {
            return Status::Ok;
        };
        let item_class = inv.items[cursor_idx].class_id;
        let Some(row) = tables.item(item_class) else {
            return Status::Ok;
        };
        let cells = page_cells(tables, inv, PAGE_CUBE, usize::from(width), usize::from(height));
        let Some((x, y)) = find_grid_position(&cells, usize::from(width), usize::from(height), usize::from(row.inv_width()), usize::from(row.inv_height())) else {
            // Cube grid full: item stays on cursor.
            return Status::Ok;
        };

        let mut item = inv.items.remove(cursor_idx);
        item.page = PAGE_CUBE;
        item.pos = (x as i32, y as i32);
        item.mode = mode::CONTAINER;
        // Direct cube insertion preserves the same fields as ordinary storage.
        if inv.native {
            item.body_loc = 0;
        }
        if has_socketed(&item) {
            item.flags |= flag::RELOAD;
        }
        item.flags &= !flag::DISABLED;
        let placed = item.clone();
        inv.items.push(item);
        let mut unported = Vec::new();
        // Cube placement applies the item to its owner.
        inv.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed, &mut unported);
        inv.upsert(cursor_guid, UPDATE_PUT_IN_CONTAINER);
        self.unported.extend(unported);
        Status::Ok
    }

    /// Stack removal (0x22) rejects unowned items as bad targets and owned items as bad parameters.
    /// No state or packet changes.
    pub(crate) fn remove_stack_item(&self, client: usize, packet: &[u8]) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("5-byte 0x22"));
        let owned = self.inventories.iter().find(|i| i.client == client).is_some_and(|i| i.position(guid).is_some());
        if !owned {
            return Status::BadTarget;
        }
        Status::BadParams
    }

    /// Merge the source into the destination (0x21) and send quantity changes and 0x9C action 0x0A.
    pub(crate) fn merge_stackables(&mut self, client: usize, player_guid: u32, packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let src_guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x21"));
        let dst_guid = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x21"));
        // Accept an inventory item or the hand item.
        if self.inventory(client).position(src_guid).is_none() || self.inventory(client).position(dst_guid).is_none() {
            return Status::BadTarget;
        }
        if src_guid == dst_guid {
            return Status::BadParams;
        }

        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inv = self.inventory(client);
        inv.send_stackable_usage_packets();
        let src_idx = inv.position(src_guid).expect("src present");
        let dst_idx = inv.position(dst_guid).expect("dst present");
        if inv.items[dst_idx].mode == mode::CONTAINER && inv.items[dst_idx].page == PAGE_TRADE_OWN {
            return Status::BadParams;
        }
        if !stackables_equal(tables, &inv.items[src_idx], &inv.items[dst_idx]) || inv.items[src_idx].class_id != inv.items[dst_idx].class_id {
            return Status::Ok;
        }

        let src_qty = current(&inv.items[src_idx], stat::QUANTITY);
        let dst_qty = current(&inv.items[dst_idx], stat::QUANTITY);
        let max = max_stack(tables, &inv.items[dst_idx]);
        if src_qty < 0 || dst_qty < 0 || max < 0 {
            return Status::BadParams;
        }
        let combined = src_qty.wrapping_add(dst_qty);
        let both_books = inv.items[src_idx].item_type == item_type::BOOK && inv.items[dst_idx].item_type == item_type::BOOK;

        if combined > max {
            // Fill the destination, mark it ignored and leave excess quantity on the source.
            let dst = &mut inv.items[dst_idx];
            dst.set(stat::QUANTITY, max);
            dst.flags |= flag::IGNORE;
            let dst_clone = dst.clone();
            inv.direct.push(update_item_stats(dst_guid, true, stat::QUANTITY, max as u32, 0));

            let left = dst_qty.wrapping_sub(max).wrapping_add(src_qty);
            let src = &mut inv.items[src_idx];
            src.set(stat::QUANTITY, left);
            inv.direct.push(update_item_stats(src_guid, true, stat::QUANTITY, left as u32, 0));

            if both_books {
                inv.update_book_skill_quantity(tables, player_guid, max.wrapping_sub(dst_qty), &dst_clone);
            }
        } else {
            // Full merge: carry over lower durability if applicable, sum quantity, destroy source.
            let transfer_dura = if item_has_durability(tables, &inv.items[src_idx]) {
                let src_dura = current(&inv.items[src_idx], stat::DURABILITY);
                let dst_dura = current(&inv.items[dst_idx], stat::DURABILITY);
                (src_dura < dst_dura).then_some(src_dura)
            } else {
                None
            };
            if let Some(src_dura) = transfer_dura {
                inv.items[dst_idx].set(stat::DURABILITY, src_dura);
                inv.direct.push(update_item_stats(dst_guid, true, stat::DURABILITY, src_dura as u32, 0));
            }
            let dst = &mut inv.items[dst_idx];
            dst.set(stat::QUANTITY, combined);
            let dst_clone = dst.clone();
            inv.direct.push(update_item_stats(dst_guid, true, stat::QUANTITY, combined as u32, 0));
            if both_books {
                inv.update_book_skill_quantity(tables, player_guid, src_qty, &dst_clone);
            }
            let removed = inv.items.remove(src_idx);
            inv.updates.retain(|&(g, _)| g != src_guid);
            inv.direct.push(destroy_hand_item_packet(player_guid));
            // Queue the stack update (0x9C action 0x0A) and refresh inventory.
            inv.upsert(dst_guid, Update::Ex(action::ADD_QUANTITY));
            self.cancel_item_replenish(&removed);
            return Status::Ok;
        }

        // Queue the stack update (0x9C action 0x0A) and refresh inventory.
        inv.upsert(dst_guid, Update::Ex(action::ADD_QUANTITY));
        Status::Ok
    }

    /// Automatically belt an eligible inventory item (0x63). A busy cursor reports inventory full
    /// (0x5A type 0x0E).
    pub(crate) fn item_to_belt_auto(&mut self, client: usize, player_guid: u32, packet: &[u8]) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("5-byte 0x63"));
        let Some(idx) = self
            .inventory(client)
            .position(guid)
            .filter(|&i| self.inventory(client).items[i].mode == mode::CONTAINER)
        else {
            return Status::BadTarget;
        };
        if self.inventory(client).hand_item().is_some() {
            self.inventory(client).direct.push(inventory_full_message_packet());
            return Status::BadData;
        }

        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let item = self.inventory(client).items[idx].clone();
        if !tables.item_type_row(item.item_type).is_some_and(|t| t.beltable()) {
            return Status::BadData;
        }
        if item.page != PAGE_INVENTORY {
            return Status::BadParams;
        }

        let slot = self.inventory(client).find_belt_slot(tables, &item);
        let Some(slot) = slot.filter(|&s| (0..BELT_CELLS).contains(&s)) else {
            return Status::Ok;
        };
        if !self.move_permission(client, guid) {
            return Status::Ok;
        }

        let inv = self.inventory(client);
        let Some(idx) = inv.position(guid) else {
            return Status::BadData;
        };
        if inv.items[idx].page != PAGE_INVENTORY || inv.items[idx].mode != mode::CONTAINER {
            return Status::BadData;
        }
        if !is_beltable_1x1(tables, &inv.items[idx]) || inv.belt_cell(slot).is_some() {
            return Status::Ok;
        }

        // Auto-belting also records the withdrawal for later use after the item leaves the belt.
        inv.items[idx].previous_page = PAGE_INVENTORY;
        let mut unported = Vec::new();
        match serialize::item_unit_packet(tables, &inv.items[idx], action::REMOVE_FROM_CONTAINER, 0, (UNIT_PLAYER, player_guid)) {
            Some(pkt) => inv.direct.push(pkt),
            None => unported.push((guid, "item serialization (0x63 remove from container)")),
        }

        // Placing the withdrawn item appends it to the carried list.
        let mut target = inv.items.remove(idx);
        target.mode = mode::BELT;
        target.page = PAGE_NONE;
        target.pos = (slot, 0);
        target.body_loc = 0;

        // Send belt placement immediately (0x9C action 0x0E).
        match serialize::item_packet(tables, &target, action::PUT_IN_BELT, 0) {
            Some(pkt) => inv.direct.push(pkt),
            None => unported.push((guid, "item serialization (0x63 put in belt)")),
        }
        inv.items.push(target);
        inv.refresh = true;
        self.unported.extend(unported);
        Status::Ok
    }

    /// Swap the cursor and grid items (0x1F), sending 0x9C action 0x0D for both.
    pub(crate) fn swap_cursor_and_grid_item(&mut self, client: usize, player_guid: u32, class_id: i32, packet: &[u8]) -> Status {
        if packet.len() != 0x11 {
            return Status::BadParams;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("17-byte 0x1F"));
        let (cursor_guid, grid_guid, x, y) = (word(1), word(5), word(9) as i32, word(13) as i32);
        let Some(cursor_idx) = self.on_cursor(client, cursor_guid) else {
            return Status::BadTarget;
        };
        let Some(grid_idx) = self
            .inventory(client)
            .position(grid_guid)
            .filter(|&i| self.inventory(client).items[i].mode == mode::CONTAINER)
        else {
            return Status::BadTarget;
        };
        let page = self.inventory(client).items[grid_idx].page;
        if page == PAGE_TRADE_OTHER || page == PAGE_TRADE_OWN {
            return Status::BadParams;
        }
        if !self.move_permission(client, grid_guid) {
            return Status::Ok;
        }

        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inv = self.inventory(client);
        inv.send_stackable_usage_packets();
        if page == PAGE_CUBE && inv.items[cursor_idx].code == CUBE_CODE {
            return Status::Ok;
        }
        let Some((width, height)) = inv.page_grid(tables, class_id, page) else {
            return Status::BadParams;
        };
        // Check that `cursor_item` fits at `(x, y)` on `page` once `grid_item` is lifted.
        let Some(cursor_row) = tables.item(inv.items[cursor_idx].class_id) else {
            return Status::BadParams;
        };
        let (cw, ch) = (i32::from(cursor_row.inv_width()), i32::from(cursor_row.inv_height()));
        if cw <= 0 || ch <= 0 || x < 0 || y < 0 || x + cw > i32::from(width) || y + ch > i32::from(height) {
            return Status::BadParams;
        }
        let collides = inv
            .items
            .iter()
            .filter(|i| i.mode == mode::CONTAINER && i.page == page && i.guid != grid_guid && i.guid != cursor_guid)
            .any(|other| {
                let Some(r) = tables.item(other.class_id) else { return false };
                let (ow, oh) = (i32::from(r.inv_width()), i32::from(r.inv_height()));
                x < other.pos.0 + ow && other.pos.0 < x + cw && y < other.pos.1 + oh && other.pos.1 < y + ch
            });
        if collides {
            return Status::BadParams;
        }

        let mut unported = Vec::new();
        // Move the grid item to the cursor (0x9C action 0x0D).
        let mut lifted = inv.items.remove(grid_idx);
        lifted.page = PAGE_NONE;
        lifted.mode = mode::CURSOR;
        // A grid exchange changes the page and mode of each item independently.
        // Neither item leaves an equipment slot during this operation.
        if inv.native {
            lifted.body_loc = 0;
        }
        if has_socketed(&lifted) {
            lifted.flags |= flag::RELOAD;
        }
        lifted.flags &= !flag::DISABLED;
        let lifted_clone = lifted.clone();
        inv.items.push(lifted);
        if page != PAGE_STASH {
            inv.update_item_skill(tables, &data.skill_rules, player_guid, false, &lifted_clone, &mut unported);
        }
        inv.upsert(grid_guid, Update::Ex(action::SWAP_IN_CONTAINER));

        // Place the cursor item on the requested page and cell (0x9C action 0x0D).
        let cursor_idx = inv.position(cursor_guid).expect("cursor item present");
        let mut placed = inv.items.remove(cursor_idx);
        placed.page = page;
        placed.pos = (x, y);
        placed.mode = mode::CONTAINER;
        if inv.native {
            placed.body_loc = 0;
        }
        if has_socketed(&placed) {
            placed.flags |= flag::RELOAD;
        }
        placed.flags &= !flag::DISABLED;
        let placed_clone = placed.clone();
        inv.items.push(placed);
        if page != PAGE_STASH {
            inv.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed_clone, &mut unported);
        }
        inv.upsert(cursor_guid, Update::Ex(action::SWAP_IN_CONTAINER));
        self.unported.extend(unported);
        Status::Ok
    }

    /// Place the cursor item in belt slot 0 through 15 (0x23) and send 0x9C action 0x0E.
    pub(crate) fn item_to_belt(&mut self, client: usize, player_guid: u32, packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x23"));
        let slot = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x23"));
        let Some(idx) = self.on_cursor(client, guid) else {
            return Status::BadTarget;
        };
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inv = self.inventory(client);
        inv.send_stackable_usage_packets();
        if !is_beltable_1x1(tables, &inv.items[idx]) || slot >= BELT_CELLS as u32 || inv.belt_cell(slot as i32).is_some() {
            return Status::Ok;
        }
        let mut item = inv.items.remove(idx);
        item.mode = mode::BELT;
        item.page = PAGE_NONE;
        item.pos = (slot as i32, 0);
        item.body_loc = 0;
        let placed = item.clone();
        inv.items.push(item);
        let mut unported = Vec::new();
        inv.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed, &mut unported);
        inv.upsert(guid, UPDATE_PUT_IN_BELT);
        self.unported.extend(unported);
        Status::Ok
    }

    /// Take a belt item to the cursor (0x24) and compact its column.
    pub(crate) fn item_from_belt(&mut self, client: usize, player_guid: u32, packet: &[u8]) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("5-byte 0x24"));
        let Some(idx) = self
            .inventory(client)
            .position(guid)
            .filter(|&i| self.inventory(client).items[i].mode == mode::BELT)
        else {
            return Status::BadTarget;
        };
        if !self.move_permission(client, 0) {
            return Status::Ok;
        }
        if self.inventory(client).hand_item().is_some() {
            return Status::BadData;
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inv = self.inventory(client);
        inv.send_stackable_usage_packets();
        let slot = inv.items[idx].pos.0;
        let mut item = inv.items.remove(idx);
        item.mode = mode::CURSOR;
        item.page = PAGE_NONE;
        item.body_loc = 0;
        let taken = item.clone();
        inv.items.push(item);
        let mut unported = Vec::new();
        inv.update_item_skill(tables, &data.skill_rules, player_guid, false, &taken, &mut unported);
        inv.upsert(guid, Update::Ex(action::REMOVE_FROM_BELT));
        sort_belt_column(inv, slot);
        self.unported.extend(unported);
        Status::Ok
    }

    /// Swap a beltable cursor item with a belt item (0x25) and send 0x9C action 0x10 for both.
    pub(crate) fn swap_belt_item(&mut self, client: usize, player_guid: u32, packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let cursor_guid = u32::from_le_bytes(packet[1..5].try_into().expect("9-byte 0x25"));
        let belt_guid = u32::from_le_bytes(packet[5..9].try_into().expect("9-byte 0x25"));
        let Some(cursor_idx) = self.on_cursor(client, cursor_guid) else {
            return Status::BadTarget;
        };
        let Some(belt_idx) = self
            .inventory(client)
            .position(belt_guid)
            .filter(|&i| self.inventory(client).items[i].mode == mode::BELT)
        else {
            return Status::BadTarget;
        };

        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inv = self.inventory(client);
        inv.send_stackable_usage_packets();
        if !is_beltable_1x1(tables, &inv.items[cursor_idx]) {
            return Status::Ok;
        }

        let slot = inv.items[belt_idx].pos.0;
        let mut unported = Vec::new();
        let mut old = inv.items.remove(belt_idx);
        old.mode = mode::CURSOR;
        old.page = PAGE_NONE;
        old.body_loc = 0;
        let old_clone = old.clone();
        inv.items.push(old);
        inv.update_item_skill(tables, &data.skill_rules, player_guid, false, &old_clone, &mut unported);
        inv.upsert(belt_guid, Update::Ex(action::SWAP_IN_BELT));

        let cursor_idx = inv.position(cursor_guid).expect("cursor item present");
        let mut placed = inv.items.remove(cursor_idx);
        placed.mode = mode::BELT;
        placed.page = PAGE_NONE;
        placed.pos = (slot, 0);
        placed.body_loc = 0;
        let placed_clone = placed.clone();
        inv.items.push(placed);
        inv.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed_clone, &mut unported);
        inv.upsert(cursor_guid, Update::Ex(action::SWAP_IN_BELT));
        self.unported.extend(unported);
        Status::Ok
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::item::drop::quality;
    use crate::item::ground::LootData;
    use crate::seed::Seed;

    fn installed() -> Arc<LootData> {
        let root = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        Arc::new(LootData::load(&mut archives).unwrap())
    }

    fn make(tables: &ItemTables, guid: u32, code: &[u8; 4], m: u8, page: u8, pos: (i32, i32), qty: Option<i32>) -> Item {
        let class_id = tables.class_from_code(u32::from_le_bytes(*code)).expect("item code");
        let row = tables.item(class_id).expect("item row");
        let mut item = Item {
            guid,
            class_id,
            code: row.code(),
            item_type: row.item_type(),
            quality: quality::NORMAL,
            file_index: 0,
            item_level: 10,
            version: 0x65,
            flags: flag::IDENTIFIED | flag::SERVER,
            mode: m,
            page,
            previous_page: 0,
            body_loc: 0,
            pos,
            seed: Seed::from_words(0x1111, 0x2222),
            item_seed: Seed::from_words(0x3333, 0x4444),
            init_seed: 0x1111,
            mod_seed: 0x3333,
            stats: Default::default(),
            variant: 0,
            prefixes: [0; 3],
            suffixes: [0; 3],
            rare_prefix: 0,
            rare_suffix: 0,
            auto_magic: 0,
            mods: Vec::new(),
            action_stamp: 0,
            unported: Vec::new(),
            socketed: Vec::new(),
            native: None,
            named: Default::default(),
        };
        if code == b"tsc " || code == b"tbk " {
            item.suffixes[0] = 0;
        } else if code == b"isc " || code == b"ibk " {
            item.suffixes[0] = 1;
        }
        if let Some(q) = qty {
            item.set(stat::QUANTITY, q);
        }
        item
    }

    fn packet_words(op: u8, words: &[u32]) -> Vec<u8> {
        let mut p = vec![op];
        for word in words {
            p.extend_from_slice(&word.to_le_bytes());
        }
        p
    }

    fn pkt_swap_grid(cursor: u32, grid: u32, x: i32, y: i32) -> Vec<u8> {
        let mut p = vec![0x1F];
        p.extend_from_slice(&cursor.to_le_bytes());
        p.extend_from_slice(&grid.to_le_bytes());
        p.extend_from_slice(&(x as u32).to_le_bytes());
        p.extend_from_slice(&(y as u32).to_le_bytes());
        p
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn auto_belt_replaces_the_stash_page_before_returning_to_storage() {
        use d2_gs::item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage};
        use d2_items::items::{InvPage, ItemAction, ItemLocation, decode_item_packet};

        let data = installed();
        let mut loot = Loot::new(Arc::clone(&data), 10);
        let potion = make(&data.tables, 40, b"hp1 ", mode::CONTAINER, PAGE_STASH, (0, 0), None);
        loot.inventory(0).items.push(potion);
        let place = ItemCommand::PlaceCursorItem {
            item: ItemGuid(40), cell: GridCell { x: 2, y: 0 }, page: StoragePage::Inventory,
        }.encode();
        loot.take_item_to_cursor(0, 40, true, false, false).unwrap();
        loot.end_frame();
        assert_eq!(loot.item_to_inventory(0, 1, 0, &place, true), Status::Ok);
        loot.end_frame();
        assert_eq!(loot.inventory(0).items[0].previous_page, PAGE_STASH);

        assert_eq!(loot.item_to_belt_auto(0, 1, &packet_words(0x63, &[40])), Status::Ok);
        let (removed, _) = decode_item_packet(&loot.inventory(0).direct[0]).unwrap().unwrap();
        assert_eq!((removed.action, removed.item_id), (ItemAction::RemoveFromContainer, 40));
        assert_eq!(removed.item.flags.unwrap().0 & flag::REMOVED, 0);
        assert!(matches!(removed.item.location, Some(ItemLocation::Stored { x: 2, y: 0, page: Some(InvPage::Inventory), .. })));
        loot.end_frame();
        assert_eq!(loot.item_from_belt(0, 1, &packet_words(0x24, &[40])), Status::Ok);
        loot.end_frame();
        assert_eq!(loot.item_to_inventory(0, 1, 0, &place, true), Status::Ok);
        assert_eq!(loot.inventory(0).items[0].previous_page, PAGE_INVENTORY);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_scroll_cube_stack_autobelt_and_swaps_follow_the_rules() {
        let data = installed();
        let tables = &data.tables;
        let mut loot = Loot::new(Arc::clone(&data), 0x1020_3040);
        loot.inventory(0).expansion = true;

        // 1. Fill a town portal tome from 19 to 20 charges and reject another scroll.
        let tome = make(tables, 10, b"tbk ", mode::CONTAINER, PAGE_INVENTORY, (0, 0), Some(19));
        let scroll1 = make(tables, 11, b"tsc ", mode::CURSOR, PAGE_NONE, (0, 0), None);
        let id_scroll = make(tables, 12, b"isc ", mode::CONTAINER, PAGE_INVENTORY, (2, 0), None);
        loot.inventory(0).items = vec![tome, scroll1, id_scroll];
        assert_eq!(loot.scroll_into_book(&mut CollisionMap::default(), 0, 1, (10, 10), &packet_words(0x29, &[11, 10])), Status::Ok);
        assert!(loot.inventory(0).hand_item().is_none());
        assert_eq!(current(loot.inventory(0).items.iter().find(|i| i.guid == 10).unwrap(), stat::QUANTITY), 20);
        let direct = std::mem::take(&mut loot.inventory(0).direct);
        assert!(direct.iter().any(|p| p[0] == 0x42), "0x42 DESTROYHANDITEM sent");
        assert!(direct.iter().any(|p| p[0] == 0x3E), "0x3E quantity sent");
        assert!(direct.iter().any(|p| p[0] == 0x22), "0x22 book skill sent");
        // Full tome (20/20): second TP scroll stays on cursor.
        let scroll2 = make(tables, 13, b"tsc ", mode::CURSOR, PAGE_NONE, (0, 0), None);
        loot.inventory(0).items.push(scroll2);
        assert_eq!(loot.scroll_into_book(&mut CollisionMap::default(), 0, 1, (10, 10), &packet_words(0x29, &[13, 10])), Status::Ok);
        assert!(loot.inventory(0).hand_item().is_some(), "full tome leaves scroll on cursor");
        // Mismatched scroll (ID scroll into TP tome) -> BadParams.
        loot.inventory(0).items.retain(|i| i.guid != 13);
        loot.inventory(0).items.iter_mut().find(|i| i.guid == 12).unwrap().mode = mode::CURSOR;
        assert_eq!(loot.scroll_into_book(&mut CollisionMap::default(), 0, 1, (10, 10), &packet_words(0x29, &[12, 10])), Status::BadParams);
        loot.end_frame();

        // 2. Place in a 3 by 4 cube and reject nesting and overflow.
        let cube = make(tables, 20, b"box ", mode::CONTAINER, PAGE_INVENTORY, (0, 0), None);
        let cube2 = make(tables, 21, b"box ", mode::CURSOR, PAGE_NONE, (0, 0), None);
        loot.inventory(0).items = vec![cube, cube2];
        assert_eq!(loot.item_to_cube(0, 1, 1, (10, 10), &packet_words(0x2A, &[21, 20])), Status::Ok);
        assert!(loot.inventory(0).hand_item().is_some(), "cube refuses nesting inside itself");
        loot.inventory(0).items.retain(|i| i.guid != 21);
        // Fill all 12 cells (3x4) with 1x1 gems, then verify the 13th stays on cursor.
        for k in 0..12u32 {
            loot.inventory(0).items.push(make(tables, 100 + k, b"gcr ", mode::CURSOR, PAGE_NONE, (0, 0), None));
            assert_eq!(loot.item_to_cube(0, 1, 1, (10, 10), &packet_words(0x2A, &[100 + k, 20])), Status::Ok);
            assert!(loot.inventory(0).hand_item().is_none(), "gem {k} placed in cube");
        }
        loot.inventory(0).items.push(make(tables, 199, b"gcr ", mode::CURSOR, PAGE_NONE, (0, 0), None));
        assert_eq!(loot.item_to_cube(0, 1, 1, (10, 10), &packet_words(0x2A, &[199, 20])), Status::Ok);
        assert!(loot.inventory(0).hand_item().is_some(), "full cube keeps 13th gem on cursor");
        loot.end_frame();

        // 3. Check partial and complete key merges with a maximum stack of 12.
        let keys_dst = make(tables, 30, b"key ", mode::CONTAINER, PAGE_INVENTORY, (0, 0), Some(8));
        let keys_src = make(tables, 31, b"key ", mode::CURSOR, PAGE_NONE, (0, 0), Some(7));
        loot.inventory(0).items = vec![keys_dst, keys_src];
        // Partial merge: 8 + 7 -> dst=12, src=3 (stays on cursor).
        assert_eq!(loot.merge_stackables(0, 1, &packet_words(0x21, &[31, 30])), Status::Ok);
        assert_eq!(current(loot.inventory(0).items.iter().find(|i| i.guid == 30).unwrap(), stat::QUANTITY), 12);
        assert_eq!(current(loot.inventory(0).items.iter().find(|i| i.guid == 31).unwrap(), stat::QUANTITY), 3);
        let pkts = loot.updated_item_packets(0, 1);
        assert_eq!((pkts[0][0], pkts[0][1]), (0x9C, action::ADD_QUANTITY));
        loot.end_frame();
        // Full merge: dst=5 + src=3 -> dst=8, src destroyed (0x42).
        loot.inventory(0).items.iter_mut().find(|i| i.guid == 30).unwrap().set(stat::QUANTITY, 5);
        loot.inventory(0).direct.clear();
        assert_eq!(loot.merge_stackables(0, 1, &packet_words(0x21, &[31, 30])), Status::Ok);
        assert_eq!(current(loot.inventory(0).items.iter().find(|i| i.guid == 30).unwrap(), stat::QUANTITY), 8);
        assert!(loot.inventory(0).position(31).is_none(), "fully merged source deleted");
        assert!(loot.inventory(0).direct.iter().any(|p| p[0] == 0x42));
        loot.end_frame();

        // 4. Check automatic and manual belt placement, removal and swapping.
        let mut belt = make(tables, 39, b"mbl ", mode::EQUIPMENT, PAGE_NONE, (0, 0), None);
        belt.body_loc = crate::item::equip::body::BELT;
        let pot1 = make(tables, 40, b"hp1 ", mode::CONTAINER, PAGE_INVENTORY, (0, 0), None);
        let pot2 = make(tables, 41, b"hp2 ", mode::CONTAINER, PAGE_INVENTORY, (1, 0), None);
        let mp1 = make(tables, 42, b"mp1 ", mode::CURSOR, PAGE_NONE, (0, 0), None);
        loot.inventory(0).items = vec![belt, pot1, pot2, mp1];
        // Cursor busy -> 0x5A inventory full & BadData.
        loot.inventory(0).direct.clear();
        assert_eq!(loot.item_to_belt_auto(0, 1, &packet_words(0x63, &[40])), Status::BadData);
        assert!(loot.inventory(0).direct.iter().any(|p| p[0] == 0x5A && p[1] == 0x0E));
        // Put mp1 into belt slot 1 via 0x23.
        assert_eq!(loot.item_to_belt(0, 1, &packet_words(0x23, &[42, 1])), Status::Ok);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 42).unwrap().pos.0, 1);
        // Auto-belt hp1 -> slot 0, then hp2 -> slot 4 (same healing column!).
        loot.inventory(0).direct.clear();
        assert_eq!(loot.item_to_belt_auto(0, 1, &packet_words(0x63, &[40])), Status::Ok);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 40).unwrap().pos.0, 0);
        assert!(loot.inventory(0).direct.iter().any(|p| p[0] == 0x9D && p[1] == action::REMOVE_FROM_CONTAINER));
        assert!(loot.inventory(0).direct.iter().any(|p| p[0] == 0x9C && p[1] == action::PUT_IN_BELT));
        assert_eq!(loot.item_to_belt_auto(0, 1, &packet_words(0x63, &[41])), Status::Ok);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 41).unwrap().pos.0, 4);
        loot.end_frame();
        // Take hp1 from slot 0 via 0x24 -> hp1 on cursor, hp2 sorts down from slot 4 to slot 0!
        assert_eq!(loot.item_from_belt(0, 1, &packet_words(0x24, &[40])), Status::Ok);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 40).unwrap().mode, mode::CURSOR);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 41).unwrap().pos.0, 0);
        loot.end_frame();
        // Swap cursor hp1 with belt mp1 (slot 1) via 0x25 -> hp1 at slot 1, mp1 on cursor.
        assert_eq!(loot.swap_belt_item(0, 1, &packet_words(0x25, &[40, 42])), Status::Ok);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 40).unwrap().pos.0, 1);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 42).unwrap().mode, mode::CURSOR);
        let pkts = loot.updated_item_packets(0, 1);
        assert_eq!(pkts.len(), 2);
        assert!(pkts.iter().all(|p| p[0] == 0x9C && p[1] == action::SWAP_IN_BELT));
        loot.end_frame();

        // 5. Swap the mana potion on the cursor with the grid item at (5, 0).
        let gem = make(tables, 50, b"gcr ", mode::CONTAINER, PAGE_INVENTORY, (5, 0), None);
        loot.inventory(0).items.push(gem);
        assert_eq!(loot.swap_cursor_and_grid_item(0, 1, 1, &pkt_swap_grid(42, 50, 5, 0)), Status::Ok);
        let mp1 = loot.inventory(0).items.iter().find(|i| i.guid == 42).unwrap();
        assert_eq!((mp1.mode, mp1.page, mp1.pos), (mode::CONTAINER, PAGE_INVENTORY, (5, 0)));
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == 50).unwrap().mode, mode::CURSOR);
        let pkts = loot.updated_item_packets(0, 1);
        assert_eq!(pkts.len(), 2);
        assert!(pkts.iter().all(|p| p[0] == 0x9C && p[1] == action::SWAP_IN_CONTAINER));
    }
}
