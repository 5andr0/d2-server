//! Merge pickups into carried stacks and track book and scroll skill quantities. Page searches
//! follow inventory insertion order.

use super::affix;
use super::generate::{Item, flag, mode, stat};
use super::ground::Loot;
use super::pickup::{Inventory, PAGE_INVENTORY, UNIT_PLAYER};
use super::serialize::BitWriter;
use super::tables::{ItemTables, item_type};
use crate::path::CollisionMap;

/// Indestructible item stat.
const STAT_INDESTRUCTIBLE: u32 = 152;
/// Extra stack capacity.
const STAT_EXTRA_STACK: u32 = 254;
/// Stack size cap.
const MAX_STACK_CAP: i32 = 0x1FF;
/// Missing book rows have no cast skill.
const NO_ITEM_SKILL: i32 = -1;
/// Every class starts with scroll and tome skills at zero quantity until carried items add charges.
pub(crate) const DEFAULT_ITEM_SKILLS: [(i32, i32); 4] = [(217, 0), (218, 0), (219, 0), (220, 0)];

/// Sum the base and active modifier values.
pub(crate) fn current(item: &Item, id: u32) -> i32 {
    item.stat(id).wrapping_add(affix::mod_total(item, id))
}

/// Add extra stack capacity to the base maximum and cap at 0x1FF.
pub(crate) fn max_stack(tables: &ItemTables, item: &Item) -> i32 {
    let base = tables.item(item.class_id).map_or(0, |r| r.max_stack());
    base.wrapping_add(current(item, STAT_EXTRA_STACK)).min(MAX_STACK_CAP)
}

/// Check whether this item uses durability, including socketed modifiers.
pub(crate) fn item_has_durability(tables: &ItemTables, item: &Item) -> bool {
    let Some(row) = tables.item(item.class_id) else { return false };
    if row.no_durability() || row.durability() as i8 <= 0 {
        return false;
    }
    // Enhanced maximum durability and indestructibility across the item and its sockets.
    affix::max_durability(tables, item) != 0 && super::replenish::item_stat_total(item, STAT_INDESTRUCTIBLE) <= 0
}

/// Socket eligibility includes low through superior and qualities above tempered.
fn quality_can_have_sockets(quality: i32) -> bool {
    quality != 0 && (quality <= 3 || quality > 9)
}

/// Test whether the two stacks can merge.
pub(crate) fn stackables_equal(tables: &ItemTables, a: &Item, b: &Item) -> bool {
    if a.class_id != b.class_id || a.quality != b.quality || a.file_index != b.file_index {
        return false;
    }
    if !tables.item(a.class_id).is_some_and(|r| r.stackable()) {
        return false;
    }
    if (a.flags & flag::ETHEREAL) != (b.flags & flag::ETHEREAL) {
        return false;
    }
    if !quality_can_have_sockets(a.quality) || !quality_can_have_sockets(b.quality) {
        return false;
    }
    let damage = [
        stat::MINDAMAGE,
        stat::MAXDAMAGE,
        stat::SECONDARY_MINDAMAGE,
        stat::SECONDARY_MAXDAMAGE,
        stat::ITEM_THROW_MINDAMAGE,
        stat::ITEM_THROW_MAXDAMAGE,
    ];
    if damage.iter().any(|&id| current(a, id) != current(b, id)) {
        return false;
    }
    // Compare the low byte of the socket count with zero.
    current(a, stat::ITEM_NUMSOCKETS) as u8 == 0 && current(b, stat::ITEM_NUMSOCKETS) as u8 == 0
}

/// Encode the value using the requested size.
fn write_value_by_size(w: &mut BitWriter, value: u32) {
    if value < 0x100 {
        w.write(0, 1);
        w.write(value, 8);
    } else {
        w.write(1, 1);
        if value < 0x1_0000 {
            w.write(0, 1);
            w.write(value, 16);
        } else {
            w.write(1, 1);
            w.write(value, 32);
        }
    }
}

/// Item stat update 0x3E occupies 34 bytes. Byte 1 counts the used body bytes plus two.
pub(crate) fn update_item_stats(guid: u32, equipped: bool, stat_id: u32, value: u32, layer: u16) -> Vec<u8> {
    let mut w = BitWriter::default();
    write_value_by_size(&mut w, guid);
    w.write(u32::from(equipped), 1);
    w.write(stat_id, 9);
    write_value_by_size(&mut w, value);
    if layer < 0x100 {
        w.write(0, 1);
        w.write(u32::from(layer), 8);
    } else {
        w.write(1, 1);
        w.write(u32::from(layer), 16);
    }
    let body = w.into_bytes();
    let mut packet = vec![0u8; 34];
    packet[0] = 0x3E;
    packet[1] = (body.len() + 2) as u8;
    packet[2..2 + body.len()].copy_from_slice(&body);
    packet
}

/// Send a skill level update (0x21).
pub(crate) fn set_skill_level(unit_type: u8, guid: u32, skill: u16, base: u8, bonus: u8, remove: u8) -> Vec<u8> {
    let mut p = vec![0x21, unit_type, remove];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&skill.to_le_bytes());
    p.extend_from_slice(&[base, bonus, 0]);
    p
}

/// Item skill update 0x22 writes zero for removal and level bonus. The body flag distinguishes
/// corpse inventories.
pub(crate) fn update_item_skill(unit_type: u8, guid: u32, skill: i32, quantity: u8) -> Vec<u8> {
    let mut p = vec![0x22, unit_type, 0];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&(skill as u16).to_le_bytes());
    p.extend_from_slice(&[quantity, 0, 0]);
    p
}

/// Clear the spell icon with 0x3F and icon 0xFF.
pub(crate) fn clear_spell_icon(guid: u32) -> Vec<u8> {
    let mut p = vec![0x3F, 0xFF];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&0xFFFFu16.to_le_bytes());
    p
}

/// Resolve the book or scroll skill from the first suffix.
pub(crate) fn item_skill_id(tables: &ItemTables, item: &Item) -> i32 {
    let scroll = tables.is_a(item.class_id, item_type::SCROLL);
    let book = tables.is_a(item.class_id, item_type::BOOK);
    if !scroll && !book {
        return NO_ITEM_SKILL;
    }
    let Some(&(scroll_skill, book_skill)) = tables.affix.book_skills.get(usize::from(item.suffixes[0])) else {
        return NO_ITEM_SKILL;
    };
    if scroll { scroll_skill } else { book_skill }
}

impl Inventory {
    /// Items on a storage page in grid order.
    fn page_items(&self, page: u8) -> impl Iterator<Item = usize> + '_ {
        self.items.iter().enumerate().filter(move |(_, i)| i.mode == mode::CONTAINER && i.page == page).map(|(k, _)| k)
    }

    /// Equipped items in body grid order.
    fn body_items(&self) -> impl Iterator<Item = usize> + '_ {
        self.items.iter().enumerate().filter(|(_, i)| i.mode == mode::EQUIPMENT).map(|(k, _)| k)
    }

    /// Resume at `after` itself, or start at the head when omitted.
    fn search_from(list: Vec<usize>, after: Option<u32>, items: &[Item]) -> Vec<usize> {
        match after {
            Some(guid) => match list.iter().position(|&k| items[k].guid == guid) {
                Some(at) => list[at..].to_vec(),
                // The walk reaches the end without meeting the start item.
                None => Vec::new(),
            },
            None => list,
        }
    }

    /// Find an inventory tome of the exact book type with matching first suffix and spare capacity.
    pub(crate) fn find_matching_scroll_book(&self, tables: &ItemTables, item: &Item, after: Option<u32>) -> Option<usize> {
        let list = Self::search_from(self.page_items(PAGE_INVENTORY).collect(), after, &self.items);
        list.into_iter().find(|&k| {
            let book = &self.items[k];
            book.item_type == item_type::BOOK && book.suffixes[0] == item.suffixes[0] && current(book, stat::QUANTITY) < max_stack(tables, book)
        })
    }

    /// Find a compatible equipped or stored stack.
    fn find_stack_target(&self, tables: &ItemTables, item: &Item, after: Option<u32>, equipped: bool) -> Option<usize> {
        let list: Vec<usize> = if equipped { self.body_items().collect() } else { self.page_items(PAGE_INVENTORY).collect() };
        let list = Self::search_from(list, after, &self.items);
        list.into_iter().find(|&k| {
            let other = &self.items[k];
            stackables_equal(tables, other, item) && current(other, stat::QUANTITY) < max_stack(tables, other)
        })
    }

    /// Update the tome's skill quantity.
    pub(crate) fn update_book_skill_quantity(&mut self, tables: &ItemTables, player_guid: u32, delta: i32, book: &Item) {
        let skill = item_skill_id(tables, book);
        let Some(entry) = self.skills.iter_mut().find(|(id, _)| *id == skill) else { return };
        entry.1 = entry.1.wrapping_add(delta);
        let quantity = entry.1;
        self.direct.push(update_item_skill(UNIT_PLAYER, player_guid, skill, quantity as u8));
    }

    /// Allocate missing skills with 0x21 and send the new quantity with 0x22 before resetting
    /// depleted selections to Attack.
    pub(crate) fn update_item_skill(
        &mut self,
        tables: &ItemTables,
        rules: &[super::skill_select::SkillRule],
        player_guid: u32,
        add: bool,
        item: &Item,
        unported: &mut Vec<(u32, &'static str)>,
    ) {
        let skill = item_skill_id(tables, item);
        if skill == NO_ITEM_SKILL {
            return;
        }
        let mut quantity = current(item, stat::QUANTITY);
        if quantity == 0 {
            if tables.is_a(item.class_id, item_type::BOOK) {
                return;
            }
            quantity = 1;
        }
        let at = self.skills.iter().position(|(id, _)| *id == skill);
        let total = match (add, at) {
            (true, None) => {
                // Allocate a missing skill at base level 1 and send 0x21.
                self.skills.push((skill, quantity));
                self.direct.push(set_skill_level(UNIT_PLAYER, player_guid, skill as u16, 1, 0, 0));
                quantity
            }
            (true, Some(at)) => self.skills[at].1.wrapping_add(quantity),
            (false, None) => return,
            (false, Some(at)) => self.skills[at].1.wrapping_sub(quantity).max(0),
        };
        if let Some(at) = self.skills.iter().position(|(id, _)| *id == skill) {
            self.skills[at].1 = total;
        }
        self.direct.push(update_item_skill(UNIT_PLAYER, player_guid, skill, total as u8));
        if total == 0 {
            let mut packets = Vec::new();
            self.reset_emptied_skill(rules, player_guid, skill, &mut packets, unported);
            self.direct.extend(packets);
        }
    }

    /// Reset a book or scroll skill quantity and send 0x22 with zero. Ignore other items.
    pub(crate) fn reset_book_scroll_skill_quantity(&mut self, tables: &ItemTables, player_guid: u32, item: &Item) {
        let skill = item_skill_id(tables, item);
        if skill == NO_ITEM_SKILL {
            return;
        }
        if let Some(entry) = self.skills.iter_mut().find(|(id, _)| *id == skill) {
            entry.1 = 0;
        }
        self.direct.push(update_item_skill(UNIT_PLAYER, player_guid, skill, 0));
    }

    /// Clear quantities for all stored books and scrolls, then add back inventory-page charges in
    /// list order.
    pub(crate) fn rebuild_book_scroll_skill_quantities(
        &mut self,
        tables: &ItemTables,
        rules: &[super::skill_select::SkillRule],
        player_guid: u32,
        unported: &mut Vec<(u32, &'static str)>,
    ) {
        let stored: Vec<Item> = self.items.iter().filter(|i| i.mode == mode::CONTAINER).cloned().collect();
        let mut count = 0usize;
        for item in &stored {
            self.reset_book_scroll_skill_quantity(tables, player_guid, item);
            if item.page == PAGE_INVENTORY {
                count += 1;
            }
        }
        for item in stored.iter().filter(|i| i.page == PAGE_INVENTORY).take(count) {
            self.update_item_skill(tables, rules, player_guid, true, item, unported);
        }
    }

    /// Clear carried cursor flags and their client spell icons.
    pub(crate) fn send_stackable_usage_packets(&mut self) {
        let mut cleared = Vec::new();
        for item in &mut self.items {
            if item.flags & flag::CURSOR != 0 {
                item.flags &= !flag::CURSOR;
                cleared.push(item.guid);
            }
        }
        for guid in cleared {
            self.direct.push(clear_spell_icon(guid));
        }
    }
}

impl Loot {
    /// Return true to finish pickup even when a partial merge leaves a book on the ground.
    pub(crate) fn check_inventory_space(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, index: usize) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let class_id = self.items[index].item.class_id;
        if tables.is_a(class_id, item_type::SCROLL) {
            // Try inserting a scroll into a matching tome first.
            let item = self.items[index].item.clone();
            let Some(book) = self.inventory(client).find_matching_scroll_book(tables, &item, None) else { return false };
            return self.insert_scroll_into_book(map, client, player_guid, index, book);
        }
        if tables.is_a(class_id, item_type::BOOK) {
            return self.check_auto_stack(map, client, player_guid, index);
        }
        if !tables.item(class_id).is_some_and(|r| r.stackable()) {
            return false;
        }
        if tables.item_type_row(self.items[index].item.item_type).is_some_and(|t| t.autostack()) {
            return self.auto_stack_item(map, client, player_guid, index);
        }
        false
    }

    /// Transfer a ground scroll to a carried tome.
    fn insert_scroll_into_book(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, index: usize, book: usize) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        self.inventory(client).send_stackable_usage_packets();
        let scroll = self.items[index].item.clone();
        if !(scroll.mode == mode::GROUND || scroll.mode == mode::CURSOR) || !tables.is_a(scroll.class_id, item_type::SCROLL) {
            return false;
        }
        let inventory = self.inventory(client);
        let target = &inventory.items[book];
        if target.mode != mode::CONTAINER || target.item_type != item_type::BOOK || target.suffixes[0] != scroll.suffixes[0] {
            return false;
        }
        if current(target, stat::QUANTITY) >= max_stack(tables, target) {
            return false;
        }
        // Remove the scroll from the ground because it was never on the cursor.
        let removed = self.take_from_ground(map, index);
        self.cancel_item_replenish(&removed);
        let inventory = self.inventory(client);
        let target = &mut inventory.items[book];
        target.set(stat::QUANTITY, target.stat(stat::QUANTITY).wrapping_add(1));
        let (guid, quantity) = (target.guid, current(target, stat::QUANTITY));
        let book_item = target.clone();
        inventory.direct.push(update_item_stats(guid, true, stat::QUANTITY, quantity as u32, 0));
        inventory.update_book_skill_quantity(tables, player_guid, 1, &book_item);
        true
    }

    /// Try merging a ground tome.
    fn check_auto_stack(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, index: usize) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let source = self.items[index].item.clone();
        let inventory = self.inventory(client);
        let Some(book) = inventory.find_matching_scroll_book(tables, &source, None) else { return false };
        let src = current(&source, stat::QUANTITY);
        let dst = current(&inventory.items[book], stat::QUANTITY);
        let max = max_stack(tables, &inventory.items[book]);
        let total = dst.wrapping_add(src);
        if total > max {
            let target = &mut inventory.items[book];
            target.set(stat::QUANTITY, max);
            let book_item = target.clone();
            inventory.direct.push(update_item_stats(book_item.guid, true, stat::QUANTITY, max as u32, 0));
            let left = dst - max + src;
            inventory.direct.push(update_item_stats(source.guid, true, stat::QUANTITY, left as u32, 0));
            inventory.update_book_skill_quantity(tables, player_guid, max - dst, &book_item);
            self.items[index].item.set(stat::QUANTITY, left);
            return true;
        }
        let target = &mut inventory.items[book];
        target.set(stat::QUANTITY, total);
        let book_item = target.clone();
        inventory.direct.push(update_item_stats(book_item.guid, true, stat::QUANTITY, total as u32, 0));
        inventory.update_book_skill_quantity(tables, player_guid, src, &book_item);
        let removed = self.take_from_ground(map, index);
        self.cancel_item_replenish(&removed);
        true
    }

    /// Automatically merge a ground stack.
    fn auto_stack_item(&mut self, map: &mut CollisionMap, client: usize, player_guid: u32, index: usize) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        if current(&self.items[index].item, stat::QUANTITY) <= 0 {
            return false;
        }
        let quiver = tables.item_type_row(self.items[index].item.item_type).is_some_and(|t| t.quiver() != 0);
        let mut target: Option<u32> = None;
        loop {
            let source = self.items[index].item.clone();
            let inventory = self.inventory(client);
            let equipped = if quiver { inventory.find_stack_target(tables, &source, target, true) } else { None };
            let Some(dst_index) = equipped.or_else(|| inventory.find_stack_target(tables, &source, target, false)) else {
                return false;
            };
            target = Some(inventory.items[dst_index].guid);
            if stackables_equal(tables, &source, &inventory.items[dst_index]) {
                let src = current(&source, stat::QUANTITY);
                let dst = current(&inventory.items[dst_index], stat::QUANTITY);
                let max = max_stack(tables, &inventory.items[dst_index]);
                let books = source.item_type == item_type::BOOK && inventory.items[dst_index].item_type == item_type::BOOK;
                if src + dst <= max {
                    let total = src + dst;
                    if item_has_durability(tables, &source) {
                        let src_dura = current(&source, stat::DURABILITY);
                        let dst_item = &mut inventory.items[dst_index];
                        if src_dura < current(dst_item, stat::DURABILITY) {
                            dst_item.set(stat::DURABILITY, src_dura);
                            let guid = dst_item.guid;
                            inventory.direct.push(update_item_stats(guid, true, stat::DURABILITY, src_dura as u32, 0));
                        }
                    }
                    let dst_item = &mut inventory.items[dst_index];
                    dst_item.set(stat::QUANTITY, total);
                    let dst_item = dst_item.clone();
                    inventory.direct.push(update_item_stats(dst_item.guid, true, stat::QUANTITY, total as u32, 0));
                    if books {
                        inventory.update_book_skill_quantity(tables, player_guid, src, &dst_item);
                    }
                    self.items[index].item.set(stat::QUANTITY, 0);
                    let removed = self.take_from_ground(map, index);
                    self.cancel_item_replenish(&removed);
                    return true;
                }
                let dst_item = &mut inventory.items[dst_index];
                dst_item.set(stat::QUANTITY, max);
                let dst_item = dst_item.clone();
                inventory.direct.push(update_item_stats(dst_item.guid, true, stat::QUANTITY, max as u32, 0));
                if books {
                    inventory.update_book_skill_quantity(tables, player_guid, max - dst, &dst_item);
                }
                self.items[index].item.set(stat::QUANTITY, dst - max + src);
            }
            if current(&self.items[index].item, stat::QUANTITY) <= 0 {
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_item_stats_widths_follow_write_value_by_size() {
        // guid 5 (9 bits), equipped 1, stat 0x46 (9 bits), value 20 (9 bits), layer 0 (9 bits):
        // 37 bits = 5 bytes, byte 1 = 7.
        let p = update_item_stats(5, true, 0x46, 20, 0);
        assert_eq!(p.len(), 34);
        assert_eq!(p[0], 0x3E);
        assert_eq!(p[1], 7);
        // bit 0 = 0 (small guid), bits 1..9 = 5, bit 9 = 1 (equipped), bits 10..19 = 0x46.
        assert_eq!(p[2], 5 << 1);
        assert_eq!(p[3] & 0x3, 0b10);
        // guid 0x1234 takes 1 + 1 + 16 bits.
        let p = update_item_stats(0x1234, true, 0x46, 300, 0x100);
        assert_eq!(p[1], ((18 + 1 + 9 + 18 + 17) as usize).div_ceil(8) as u8 + 2);
    }

    #[test]
    fn update_item_skill_layout() {
        assert_eq!(update_item_skill(0, 0x11223344, 220, 7), [0x22, 0, 0, 0x44, 0x33, 0x22, 0x11, 220, 0, 7, 0, 0]);
        assert_eq!(clear_spell_icon(9), [0x3F, 0xFF, 9, 0, 0, 0, 0xFF, 0xFF]);
    }

    #[test]
    fn socket_quality_gate() {
        assert!(!quality_can_have_sockets(0));
        assert!(quality_can_have_sockets(1) && quality_can_have_sockets(2) && quality_can_have_sockets(3));
        assert!(!quality_can_have_sockets(4) && !quality_can_have_sockets(7) && !quality_can_have_sockets(9));
    }
}
