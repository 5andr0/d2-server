//! Skills granted by item charges.
//!
//! Each item grants one node per skill. The stat layer packs the skill ID above the level bits. The
//! value packs maximum charges above the remaining count in the low byte. Casting spends a charge
//! instead of mana and sends the owner a 0x3E update. Depletion removes the node, resets affected
//! skill selections and updates the pet limit.
//!
//! Rebuild nodes from usable equipped items outside the swap slots on each read so levels and
//! charges reflect the current stats.

use super::*;
use crate::item::generate::{Item, mode as item_mode};
use crate::item::skill_select::OWN;

/// Stat ID for charged skills.
pub(crate) const STAT_ITEM_CHARGED_SKILL: u32 = 204;
/// Flag for magic modifier lists.
const LIST_FLAG_MAGIC: u32 = 0x40;
/// The inactive-chain flag of an item list.
const LIST_FLAG_INACTIVE: u32 = 0x2000;
/// Inactive weapon slots.
const SWAP_RIGHT: u8 = 11;
const SWAP_LEFT: u8 = 12;

/// A skill granted by a specific item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChargedSkill {
    /// GUID of the granting item.
    pub(crate) owner: u32,
    pub(crate) skill: i32,
    /// Level encoded in the stat layer.
    pub(crate) level: i32,
    /// Remaining charges in the low byte.
    pub(crate) charges: i32,
    /// The stat layer the node came from.
    pub(crate) layer: u16,
}

impl ChargedSkill {
    /// Item-owned entries use the level encoded on the item without player bonuses.
    pub(super) fn effective_level(&self, st: &State) -> i32 {
        self.level.max(0).min(st.rules.experience.max_level(0))
    }
}

/// Combine base stats and active modifier lists at the requested layer.
fn item_current(item: &Item, stat: u32, layer: u32) -> i32 {
    let key = (stat << 16) | (layer & 0xFFFF);
    let base = item.stats.get(&key).copied().unwrap_or(0);
    item.mods.iter().filter(|l| l.flags & LIST_FLAG_INACTIVE == 0).map(|l| l.get(stat, layer)).fold(base, i32::wrapping_add)
}

/// Level bit count and mask from the loot tables.
fn charged_bits(st: &State) -> Option<(u32, u32)> {
    let loot = st.loot.as_ref()?;
    let affix = &loot.data.tables.affix;
    Some((affix.charged_bits, affix.charged_mask))
}

/// The player's inventory record.
fn inventory<'a>(st: &'a State, unit: UnitId) -> Option<&'a crate::item::pickup::Inventory> {
    let client = st.units.get(unit as usize)?.client?;
    st.loot.as_ref()?.inventories.iter().find(|i| i.client == client)
}

/// Scan usable equipped items in inventory order, skipping swap slots and empty charges. Later
/// layers of the same skill on one item update its node.
pub(crate) fn charged_skills(st: &State, unit: UnitId) -> Vec<ChargedSkill> {
    let (Some(inventory), Some((bits, mask))) = (inventory(st, unit), charged_bits(st)) else { return Vec::new() };
    equipped_charges(&inventory.items, bits, mask)
}

/// The inventory is available during save restoration, before the player enters the area.
pub(crate) fn equipped_charges(items: &[Item], bits: u32, mask: u32) -> Vec<ChargedSkill> {
    let mut nodes: Vec<ChargedSkill> = Vec::new();
    for item in items {
        if item.mode != item_mode::EQUIPMENT || !crate::item::stats::usable(item) || matches!(item.body_loc, SWAP_RIGHT | SWAP_LEFT) {
            continue;
        }
        let mut layers: Vec<u16> = item.stats.keys().copied().filter(|k| k >> 16 == STAT_ITEM_CHARGED_SKILL).map(|k| k as u16).collect();
        for list in item.mods.iter().filter(|l| l.flags & LIST_FLAG_INACTIVE == 0) {
            layers.extend(list.stats.iter().filter(|(k, _)| k >> 16 == STAT_ITEM_CHARGED_SKILL).map(|(k, _)| *k as u16));
        }
        layers.sort_unstable();
        layers.dedup();
        for layer in layers {
            let skill = (u32::from(layer) >> (bits & 31)) as i32;
            let level = (u32::from(layer) & mask) as i32;
            let charges = item_current(item, STAT_ITEM_CHARGED_SKILL, u32::from(layer)) & 0xFF;
            // Ignore levels below one.
            if level <= 0 {
                continue;
            }
            let existing = nodes.iter().position(|n| n.owner == item.guid && n.skill == skill);
            if charges > 0 {
                let node = ChargedSkill { owner: item.guid, skill, level, charges, layer };
                match existing {
                    Some(i) => nodes[i] = node,
                    None => nodes.push(node),
                }
            } else if let Some(i) = existing {
                nodes.remove(i);
            }
        }
    }
    nodes
}

/// Find the skill granted by this item.
pub(crate) fn charged_node(st: &State, unit: UnitId, skill: i32, owner: u32) -> Option<ChargedSkill> {
    if owner == OWN {
        return None;
    }
    charged_skills(st, unit).into_iter().find(|n| n.skill == skill && n.owner == owner)
}

/// Clamp to the maximum level without adding player skill bonuses.
pub(crate) fn charged_level(st: &State, unit: UnitId, skill: i32, owner: u32) -> Option<i32> {
    Some(charged_node(st, unit, skill, owner)?.effective_level(st))
}

/// The hand's owner for `skill_id`: the selection's owner when the selected skill on that hand
/// is `skill_id`, else -1 (an Attack fallback is the unit's own skill).
pub(crate) fn hand_owner(st: &State, unit: UnitId, left: bool, skill_id: i32) -> u32 {
    let selected = if left { st.combat.left_skill.get(&unit) } else { st.combat.right_skill.get(&unit) };
    if selected.copied() != Some(skill_id) {
        return OWN;
    }
    inventory(st, unit).map_or(OWN, |i| {
        let hand = if left { i.hands.left } else { i.hands.right };
        if hand.skill == skill_id { hand.owner } else { OWN }
    })
}

/// Return the item owner only if the current skill matches `skill_id`.
pub(crate) fn current_item_owner(st: &State, unit: UnitId, skill_id: i32) -> Option<u32> {
    if st.combat.current_skill.get(&unit).copied() != Some(skill_id) {
        return None;
    }
    st.combat.current_owner.get(&unit).filter(|(s, _)| *s == skill_id).map(|(_, o)| *o)
}

/// Check charges on the first carried item with the owner's GUID. A missing item passes this check.
pub(crate) fn charges_remaining(st: &State, unit: UnitId, node: &ChargedSkill) -> bool {
    let Some(inventory) = inventory(st, unit) else { return true };
    let layer = ((node.level & 0x3F) + (node.skill << 6)) as u32;
    match inventory.items.iter().find(|i| i.guid == node.owner) {
        Some(item) => item_current(item, STAT_ITEM_CHARGED_SKILL, layer) & 0xFF > 0,
        None => true,
    }
}

/// Search active modifier lists newest first, then socketed items. Return the socket path and list
/// index of the first matching layer.
fn find_charged_skill(item: &Item, skill: i32, level: i32, bits: u32, mask: u32, path: &mut Vec<usize>) -> Option<(usize, i32)> {
    if level.wrapping_sub(1) as u32 > 0x3E {
        return None;
    }
    let layer = ((skill as u32) << (bits & 31)).wrapping_add(mask & level as u32);
    for index in (0..item.mods.len()).rev() {
        let list = &item.mods[index];
        if list.flags & LIST_FLAG_INACTIVE != 0 || list.flags & LIST_FLAG_MAGIC == 0 {
            continue;
        }
        let value = list.get(STAT_ITEM_CHARGED_SKILL, layer);
        if value != 0 {
            return Some((index, value));
        }
    }
    for (k, socketed) in item.socketed.iter().enumerate() {
        path.push(k);
        if let Some(found) = find_charged_skill(socketed, skill, level, bits, mask, path) {
            return Some(found);
        }
        path.pop();
    }
    None
}

impl Ctx<'_> {
    /// Spend one charge, clamp the count to the item's limits and send 0x3E to the caster. Remove
    /// the skill when no charges remain.
    pub(crate) fn use_charged_skill_charge(&mut self, player: UnitId, skill_id: i32, owner: u32) {
        let Some((bits, mask)) = charged_bits(self.st) else { return };
        // Use the item's skill level without bonuses.
        let Some(level) = charged_level(self.st, player, skill_id, owner) else { return };
        let Some(client) = self.u(player).client else { return };
        let Some(loot) = self.st.loot.as_mut() else { return };
        let Some(inventory) = loot.inventories.iter_mut().find(|i| i.client == client) else { return };
        // Look up the granting item.
        let Some(item) = inventory.items.iter_mut().find(|i| i.guid == owner) else { return };
        let mut path = Vec::new();
        let Some((list, raw)) = find_charged_skill(item, skill_id, level, bits, mask, &mut path) else { return };
        let remaining = raw & 0xFF;
        if remaining <= 0 {
            return;
        }
        let layer = ((skill_id as u32) << (bits & 31)).wrapping_add(mask & level as u32);
        let mut target = &mut *item;
        for k in path {
            target = &mut target.socketed[k];
        }
        let raw = target.mods[list].get(STAT_ITEM_CHARGED_SKILL, layer);
        if raw == 0 {
            return;
        }
        let max = (raw as u32) >> 8;
        if max.wrapping_sub(1) > 0xFE {
            return;
        }
        let mut left = (remaining - 1).max(0);
        if left >= max as i32 {
            left = max as i32;
        }
        let value = (max << 8).wrapping_add(left as u32 & 0xFF);
        target.mods[list].set(STAT_ITEM_CHARGED_SKILL, layer, value as i32);
        let guid = target.guid;
        let packet = crate::item::stack::update_item_stats(guid, true, STAT_ITEM_CHARGED_SKILL, value, layer as u16);
        self.st.combat.direct.push((client, packet));
        if value & 0xFF == 0 {
            self.remove_item_skill(player, skill_id, owner);
        }
    }

    /// Silently reset hands using this skill and owner to Attack with owner -1. Clear the current
    /// skill if its ID matches, then recalculate the pet cap and trim excess pets.
    pub(crate) fn remove_item_skill(&mut self, player: UnitId, skill_id: i32, owner: u32) {
        self.st.combat.summon.remove_charged_skill(player, skill_id, owner);
        let Some(client) = self.u(player).client else { return };
        if let Some(inventory) = self.st.loot.as_mut().and_then(|l| l.inventories.iter_mut().find(|i| i.client == client)) {
            let node = crate::item::skill_select::Hand { skill: skill_id, owner };
            if inventory.hands.left == node {
                inventory.hands.left = crate::item::skill_select::Hand::default();
                self.st.combat.left_skill.insert(player, skill::ATTACK);
            }
            if inventory.hands.right == node {
                inventory.hands.right = crate::item::skill_select::Hand::default();
                self.st.combat.right_skill.insert(player, skill::ATTACK);
            }
        }
        if self.st.combat.current_skill.get(&player).copied() == Some(skill_id) {
            self.st.combat.current_skill.remove(&player);
            self.st.combat.current_owner.remove(&player);
        }
        self.update_pet_max(player, skill_id);
    }
}
