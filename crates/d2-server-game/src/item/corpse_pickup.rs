//! Recover equipment in repeated passes. Try the saved slot, an alternate arm or ring and the
//! inventory grid while progress continues. Then process remaining items in corpse order, trying
//! equipment and belt before allowing grid placement from the second pass onward.
//!
//! Recompute requirements with equipment recovered so far. Restart durability and quantity
//! regeneration for recovered items.

use super::equip::{Wearer, body, check_equip_requirements, find_best_body_loc};
use super::generate::{Item, PAGE_NONE, flag, mode};
use super::ground::Loot;
use super::pickable::{Pickable, check_if_pickable};
use super::pickup::{Inventory, PAGE_INVENTORY, Picker, UPDATE_EQUIPPED, UPDATE_PUT_IN_BELT, UPDATE_PUT_IN_CONTAINER, find_grid_position, grid_cells};
use super::stats::{live_wearer, update_primary_weapon};
use super::tables::{ItemTables, item_type};

/// Classes with special weapon pairing rules.
const CLASS_BARBARIAN: i32 = 4;
const CLASS_ASSASSIN: i32 = 6;

/// Return the opposite arm, ring or swap slot, or zero without a partner.
pub(crate) fn alternate_body_loc(loc: u8) -> u8 {
    use super::equip::body::{LEFT_ARM, LEFT_RING, RIGHT_ARM, RIGHT_RING, SWAP_LEFT, SWAP_RIGHT};
    match loc {
        RIGHT_ARM => LEFT_ARM,
        LEFT_ARM => RIGHT_ARM,
        RIGHT_RING => LEFT_RING,
        LEFT_RING => RIGHT_RING,
        SWAP_RIGHT => SWAP_LEFT,
        SWAP_LEFT => SWAP_RIGHT,
        _ => 0,
    }
}

/// Prefer the saved slot, then the free alternate. Arm pairs must respect ammunition, two-handed
/// and dual-wield rules. Barbarians can use eligible two-handed weapons in one hand. Assassins can
/// pair two claw weapons.
pub(crate) fn resolve_equip_conflict(tables: &ItemTables, class_id: i32, item: &Item, main: Option<&Item>, alt: Option<&Item>, loc: u8) -> (bool, u8) {
    let (c1, c2, loc) = match (main, alt) {
        (Some(_), Some(_)) => return (false, loc),
        (None, None) => return (true, loc),
        (Some(m), None) => (None::<&Item>, m, alternate_body_loc(loc)),
        (None, Some(a)) => (None, a, loc),
    };
    if !matches!(loc, body::RIGHT_ARM | body::LEFT_ARM | body::SWAP_RIGHT | body::SWAP_LEFT) {
        return (c1.is_none(), loc);
    }
    let shoots = |i: &Item| tables.item_type_row(i.item_type).map_or(0, |t| t.shoots());
    let quiver = |i: &Item| tables.item_type_row(i.item_type).map_or(0, |t| t.quiver());
    let is_a = |i: &Item, t: i16| tables.is_a(i.class_id, i32::from(t));
    if shoots(item) > 0 {
        return (is_a(c2, shoots(item)), loc);
    }
    if quiver(item) != 0 {
        return (shoots(c2) > 0 && is_a(item, shoots(c2)), loc);
    }
    if shoots(c2) > 0 {
        return (is_a(item, shoots(c2)), loc);
    }
    if quiver(c2) > 0 {
        return (is_a(item, quiver(c2)), loc);
    }
    // Check the two-handed flag without the one-handed exception.
    let two_handed = |i: &Item| {
        let row = tables.item(i.class_id);
        row.is_some_and(|r| r.two_handed()) && !(class_id == CLASS_BARBARIAN && row.is_some_and(|r| r.one_or_two_handed()))
    };
    if two_handed(item) || two_handed(c2) {
        return (false, loc);
    }
    let weapon = |i: &Item| tables.is_a(i.class_id, item_type::WEAPON);
    let equip = match (weapon(item), weapon(c2)) {
        (true, false) | (false, true) => c1.is_none(),
        (true, true) => {
            class_id == CLASS_BARBARIAN
                || (class_id == CLASS_ASSASSIN && tables.is_hand_to_hand(item.class_id) && tables.is_hand_to_hand(c2.class_id))
        }
        (false, false) => false,
    };
    (equip, loc)
}

impl Loot {
    /// Restart durability and quantity regeneration.
    fn refresh_replenish(&mut self, item: &Item) {
        self.refresh_item_replenish(item, self.current_frame);
    }

    /// Place in the first free grid space, apply item bonuses and report the pickup (0x9C action
    /// 4). Leave the item in place if the grid is full.
    fn place_in_inventory_page(&mut self, client: usize, player_guid: u32, class_id: i32, mut item: Item) -> Result<(), Item> {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let Some((w, h)) = self.inventory(client).page_grid(tables, class_id, PAGE_INVENTORY) else {
            self.unported.push((item.guid, "inventory record of the player class"));
            return Err(item);
        };
        let (w, h) = (usize::from(w), usize::from(h));
        let Some(row) = tables.item(item.class_id) else { return Err(item) };
        let inventory = self.inventory(client);
        let cells = grid_cells(tables, inventory, w, h);
        let Some((x, y)) = find_grid_position(&cells, w, h, usize::from(row.inv_width()), usize::from(row.inv_height())) else {
            return Err(item);
        };
        item.mode = mode::CONTAINER;
        item.page = PAGE_INVENTORY;
        // Grid placement preserves the previous body slot in the 0x9C update.
        item.pos = (x as i32, y as i32);
        item.flags |= flag::RELOAD;
        let guid = item.guid;
        let placed = item.clone();
        inventory.items.push(item);
        let mut unported = Vec::new();
        // Update item skills. Active charms contribute to carried stats.
        inventory.update_item_skill(tables, &data.skill_rules, player_guid, true, &placed, &mut unported);
        inventory.class_id = Some(class_id);
        inventory.upsert(guid, UPDATE_PUT_IN_CONTAINER);
        self.unported.extend(unported);
        self.quest_on_item_picked_up(Some(client), &placed);
        Ok(())
    }

    /// Combine `other` with current item stats for requirements. Return true only when the corpse
    /// is empty and can be removed.
    pub(crate) fn equip_corpse_items(&mut self, client: usize, picker: &Picker, other: &Wearer, corpse_guid: u32) -> bool {
        let Some(at) = self.corpses.iter().position(|c| c.guid == corpse_guid) else { return true };
        let mut corpse = self.corpses.remove(at);
        let pending = self.equip_corpse_inventory(client, picker, other, &mut corpse.inventory);
        if !corpse.inventory.items.is_empty() {
            self.corpses.insert(at, corpse);
        }
        pending
    }

    fn equip_corpse_inventory(&mut self, client: usize, picker: &Picker, other: &Wearer, body_inv: &mut Inventory) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        // The first loop: the body locations 1..=12 of the body.
        loop {
            let mut progress = false;
            let mut pending = 0;
            for loc in 1..0xD_u8 {
                let Some(index) = body_inv.at_body_loc(loc) else { continue };
                pending += 1;
                let item = body_inv.items[index].clone();
                let wearer = live_wearer(tables, self.inventory(client), other);
                if !check_equip_requirements(tables, &item, &item.socketed, &wearer, false) {
                    continue;
                }
                let inventory = self.inventory(client);
                let main = inventory.at_body_loc(loc).map(|i| &inventory.items[i]);
                let alt_loc = alternate_body_loc(loc);
                let alt = if alt_loc != 0 { inventory.at_body_loc(alt_loc).map(|i| &inventory.items[i]) } else { main };
                let (equip, to) = resolve_equip_conflict(tables, picker.class_id, &item, main, alt, loc);
                let taken = if !equip || !super::socket::can_wear(tables, &item, &inventory.items, &[]) {
                    match self.place_in_inventory_page(client, picker.guid, picker.class_id, item.clone()) {
                        Ok(()) => {
                            self.refresh_replenish(&item);
                            true
                        }
                        Err(_) => false,
                    }
                } else if self.inventory(client).at_body_loc(to).is_some() {
                    // The destination must be free.
                    self.unported.push((item.guid, "ItemModeEquipCorpseItems occupied body location (halt)"));
                    false
                } else {
                    let swap = to == body::SWAP_RIGHT || to == body::SWAP_LEFT;
                    let mut equipped = item.clone();
                    equipped.place_on_body(to);
                    equipped.flags |= flag::RELOAD;
                    // A qualified item contributes to later checks as soon as the
                    // player wears it. Items recovered into the grid keep their flags.
                    if !swap {
                        equipped.flags &= !flag::DISABLED;
                    }
                    let guid = equipped.guid;
                    let inventory = self.inventory(client);
                    inventory.items.push(equipped.clone());
                    inventory.class_id = Some(picker.class_id);
                    inventory.upsert(guid, UPDATE_EQUIPPED);
                    if !swap {
                        // Update the primary weapon, apply item stats and skills and validate
                        // weapon selections.
                        update_primary_weapon(tables, inventory, &equipped);
                        let mut unported = Vec::new();
                        inventory.update_item_skill(tables, &data.skill_rules, picker.guid, true, &equipped, &mut unported);
                        inventory.validate_skills = true;
                        self.unported.extend(unported);
                    }
                    self.quest_on_item_picked_up(Some(client), &equipped);
                    self.refresh_replenish(&equipped);
                    true
                };
                if taken {
                    // Queue a reload and remove the item.
                    body_inv.items.retain(|i| i.guid != item.guid);
                    pending -= 1;
                    progress = true;
                }
            }
            if pending == 0 || !progress {
                break;
            }
        }
        // The second loop: the body's remaining items in its item order.
        let mut inventory_pass = false;
        let mut pending = true;
        while !body_inv.items.is_empty() {
            let mut progress = 0;
            pending = true;
            let guids: Vec<u32> = body_inv.items.iter().map(|i| i.guid).collect();
            for guid in guids {
                let Some(index) = body_inv.items.iter().position(|i| i.guid == guid) else { continue };
                let item = body_inv.items[index].clone();
                if !self.corpse_item_pickable(client, picker, &item, &body_inv.items) {
                    pending = false;
                    continue;
                }
                let taken = if self.equip_item_at_best_body_loc(client, picker, other, &item) {
                    true
                } else if self.place_in_belt(client, picker, &item) {
                    true
                } else if inventory_pass {
                    let ok = self.place_in_inventory_page(client, picker.guid, picker.class_id, item.clone()).is_ok();
                    if !ok {
                        pending = false;
                    }
                    ok
                } else {
                    false
                };
                if taken {
                    body_inv.items.remove(index);
                    progress += 1;
                }
            }
            if progress == 0 {
                if inventory_pass {
                    break;
                }
                inventory_pass = true;
            }
        }
        // The caller rechecks equipment against the live player even if items remain.
        pending
    }

    /// Check pickup limits across carried items, other owned corpses and the current corpse.
    fn corpse_item_pickable(&self, client: usize, picker: &Picker, item: &Item, current_body: &[Item]) -> bool {
        let carried = self.inventories.iter().find(|i| i.client == client).map_or(&[][..], |i| &i.items[..]);
        let mut corpses: Vec<&[Item]> =
            self.corpses.iter().filter(|c| c.owner_client == client).map(|c| c.inventory.items.as_slice()).collect();
        corpses.push(current_body);
        check_if_pickable(&self.data.tables, item, carried, &picker.quest_record, &corpses) == Pickable::Yes
    }

    /// Equip in the best free slot that meets requirements (0x9D action 6), update the primary
    /// weapon and stats and validate weapon skills.
    fn equip_item_at_best_body_loc(&mut self, client: usize, picker: &Picker, other: &Wearer, item: &Item) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let wearer = live_wearer(tables, self.inventory(client), other);
        let carried = self.inventory(client).items.clone();
        let loc = find_best_body_loc(tables, item, &carried, &wearer);
        if loc == 0 {
            return false;
        }
        if self.inventory(client).at_body_loc(loc).is_some() || loc == body::SWAP_RIGHT || loc == body::SWAP_LEFT {
            self.unported.push((item.guid, "ItemModeEquipItemAtBestBodyLoc occupied or swap location (halt)"));
            return false;
        }
        let mut equipped = item.clone();
        equipped.place_on_body(loc);
        equipped.flags |= flag::RELOAD;
        let guid = equipped.guid;
        let inventory = self.inventory(client);
        inventory.items.push(equipped.clone());
        update_primary_weapon(tables, inventory, &equipped);
        inventory.class_id = Some(picker.class_id);
        inventory.upsert(guid, UPDATE_EQUIPPED);
        inventory.validate_skills = true;
        true
    }

    /// Place eligible items in the belt and update item skills (0x9C action 0x0E).
    fn place_in_belt(&mut self, client: usize, picker: &Picker, item: &Item) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        if !tables.item_type_row(item.item_type).is_some_and(|t| t.beltable()) {
            return false;
        }
        let inventory = self.inventory(client);
        let Some(slot) = inventory.find_belt_slot(tables, item) else { return false };
        let mut belted = item.clone();
        belted.mode = mode::BELT;
        belted.page = PAGE_NONE;
        belted.body_loc = 0;
        belted.pos = (slot, 0);
        belted.flags |= flag::RELOAD;
        let guid = belted.guid;
        inventory.items.push(belted.clone());
        let mut unported = Vec::new();
        inventory.update_item_skill(tables, &data.skill_rules, picker.guid, true, &belted, &mut unported);
        inventory.upsert(guid, UPDATE_PUT_IN_BELT);
        self.unported.extend(unported);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_body_loc_pairs_arms_rings_and_swap_arms() {
        assert_eq!([4, 5, 6, 7, 11, 12, 1, 3, 8].map(alternate_body_loc), [5, 4, 7, 6, 12, 11, 0, 0, 0]);
    }
}
