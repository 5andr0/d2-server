//! Restore hireling equipment and recompute item, socket and set bonuses. Recheck disabled
//! equipment until no new bonuses allow more items. A living hireling starts at full life after
//! loading.
//!
//! Equipment commands exchange items with the player's cursor. Only the owner receives the
//! hireling's equipment updates. Sounds 0x55, 0x56 and 0x57 signal rejection, failed swap and
//! success.

use std::collections::BTreeMap;

use super::body::{UPDATE_TAKEN, observer_item_packets};
use super::cube::FLAG_MAGICAL;
use super::equip::check_monster_equip_requirements;
use super::generate::{Item, flag, mode};
use super::ground::Loot;
use super::pickup::{Inventory, Status, UPDATE_EQUIPPED, Update};
use super::serialize::action;
use super::statlist::{UnitRef, unit_type};
use super::stats::monster_item_stats;
use super::tables::ItemTables;
use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::item_codec::Item as SavedItem;

/// Monster owner type for equipment messages.
const UNIT_MONSTER: u8 = 1;
/// Player owner type for hand removal (0x42).
const UNIT_PLAYER: u8 = 0;
/// Put an item on the cursor.
const UPDATE_TO_CURSOR: Update = Update::Ex(action::TO_CURSOR);

/// Item types used in hireling equipment checks.
mod mtype {
    pub(super) const SHIELD: i32 = 2;
    pub(super) const ARMOR: i32 = 3;
    pub(super) const BOW: i32 = 27;
    pub(super) const AXE: i32 = 28;
    pub(super) const SWORD: i32 = 30;
    pub(super) const SPEAR: i32 = 33;
    pub(super) const POLEARM: i32 = 34;
    pub(super) const HELM: i32 = 37;
}

/// Hireling classes with distinct equipment rules.
pub(crate) mod merc_class {
    pub(crate) const ROGUE: i32 = 0x10F;
    pub(crate) const DESERT: i32 = 0x152;
    pub(crate) const IRON_WOLF: i32 = 0x167;
    pub(crate) const BARB_AXE: i32 = 0x230;
    pub(crate) const BARB_SWORD: i32 = 0x231;
}

/// Hireling equipment sounds.
pub(crate) const SOUND_MERC_REJECT: u16 = 0x55;
pub(crate) const SOUND_MERC_SWAP_FAIL: u16 = 0x56;
pub(crate) const SOUND_MERC_EQUIP_OK: u16 = 0x57;

/// Strength, dexterity and level stats.
const STAT_STRENGTH: u32 = 0;
const STAT_DEXTERITY: u32 = 2;
const STAT_LEVEL: u32 = 12;

/// Inventory belonging to one hireling.
#[derive(Clone, Debug)]
pub(crate) struct HirelingInventory {
    /// The hireling's monster GUID.
    pub(crate) guid: u32,
    /// Client controlling the hireling's owner.
    pub(crate) owner_client: usize,
    pub(crate) inventory: Inventory,
}

/// Inventory effects of the hireling equipment command (0x61).
#[derive(Clone, Debug)]
pub(crate) struct MercEquipOutcome {
    pub(crate) status: Status,
    /// Event sound to attach to the hireling for the owner (`0x55`, `0x56`, or `0x57`).
    pub(crate) merc_sound: Option<u16>,
    /// True when the hireling's equipped items changed and `Unit::item_stats` was recomputed.
    pub(crate) new_stats: Option<BTreeMap<u32, i32>>,
    /// A successful swap schedules regeneration for the next frame.
    pub(crate) schedule_regen: bool,
    /// Healing/thawing/antidote potion consumed from the cursor to feed the hireling.
    pub(crate) fed_potion: Option<Item>,
}

/// All hirelings accept armor and helms. Rogues use bows, desert guards spears or polearms and Iron
/// Wolves shields or one-handed swords. Act V barbarians accept primal helms and either one-handed
/// axes (0x230) or swords (0x231).
pub(crate) fn merc_can_equip_type(tables: &ItemTables, class_id: i32, item: &Item) -> bool {
    let is_a = |ty: i32| tables.is_a(item.class_id, ty);
    let two_handed = tables.item(item.class_id).is_some_and(|r| r.two_handed());
    let armor_or_helm = is_a(mtype::ARMOR) || is_a(mtype::HELM);
    match class_id {
        merc_class::ROGUE => armor_or_helm || is_a(mtype::BOW),
        merc_class::DESERT => armor_or_helm || is_a(mtype::SPEAR) || is_a(mtype::POLEARM),
        merc_class::IRON_WOLF => armor_or_helm || is_a(mtype::SHIELD) || (is_a(mtype::SWORD) && !two_handed),
        merc_class::BARB_AXE => armor_or_helm || (is_a(mtype::AXE) && !two_handed) || tables.is_primal_helm(item.class_id),
        merc_class::BARB_SWORD => armor_or_helm || is_a(mtype::SWORD) || tables.is_primal_helm(item.class_id),
        _ => armor_or_helm,
    }
}

/// Use the primary slot except for Iron Wolf shields, which use the left arm.
pub(crate) fn merc_equip_body_loc(tables: &ItemTables, class_id: i32, item: &Item) -> u8 {
    let Some((_, loc1, loc2)) = tables.item_type_row(item.item_type).map(|t| t.body()) else {
        return 0;
    };
    if class_id == merc_class::IRON_WOLF && tables.is_a(item.class_id, mtype::SHIELD) {
        loc2
    } else {
        loc1
    }
}

/// Disable items that fail requirements in slots 1 through 10. Recheck intact items as bonuses
/// become active, then rebuild stats including sockets and sets.
pub(crate) fn recalc_hireling_inventory(
    tables: &ItemTables,
    items: &mut [Item],
    monster: UnitRef,
    base_stats: &BTreeMap<u32, i32>,
    extra_bonuses: &BTreeMap<u32, i32>,
    expansion: bool,
) -> BTreeMap<u32, i32> {
    let stat_now = |item_stats: &BTreeMap<u32, i32>, id: u32| -> i32 {
        base_stats
            .get(&id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(extra_bonuses.get(&id).copied().unwrap_or(0))
            .wrapping_add(item_stats.get(&(id << 16)).copied().unwrap_or(0))
    };

    let mut current_stats = monster_item_stats(tables, items, monster, base_stats);

    // Disable equipped items that fail requirements.
    for loc in 1..=10u8 {
        let Some(pos) = items.iter().position(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc) else {
            continue;
        };
        if items[pos].flags & (flag::BROKEN | flag::DISABLED) != 0 {
            continue;
        }
        let level = stat_now(&current_stats, STAT_LEVEL);
        let strength = stat_now(&current_stats, STAT_STRENGTH);
        let dexterity = stat_now(&current_stats, STAT_DEXTERITY);
        if !check_monster_equip_requirements(tables, &items[pos], &items[pos].socketed, monster.class_id, level, strength, dexterity, expansion) {
            items[pos].flags |= flag::DISABLED;
            current_stats = monster_item_stats(tables, items, monster, base_stats);
        }
    }

    // Re-enable intact items until the active set stops changing.
    loop {
        let mut reenabled = false;
        for loc in 1..=10u8 {
            let Some(pos) = items.iter().position(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc) else {
                continue;
            };
            if items[pos].flags & flag::BROKEN != 0 || items[pos].flags & flag::DISABLED == 0 {
                continue;
            }
            let level = stat_now(&current_stats, STAT_LEVEL);
            let strength = stat_now(&current_stats, STAT_STRENGTH);
            let dexterity = stat_now(&current_stats, STAT_DEXTERITY);
            if check_monster_equip_requirements(tables, &items[pos], &items[pos].socketed, monster.class_id, level, strength, dexterity, expansion) {
                items[pos].flags &= !flag::DISABLED;
                current_stats = monster_item_stats(tables, items, monster, base_stats);
                reenabled = true;
            }
        }
        if !reenabled {
            break;
        }
    }

    // Rebuild set masks and bonuses using active equipment.
    monster_item_stats(tables, items, monster, base_stats)
}

impl Loot {
    /// Discard the equipment timers with the inventories that own the items.
    pub(crate) fn remove_hireling_inventories(&mut self, remove: impl Fn(&HirelingInventory) -> bool) {
        self.hirelings.retain(|hireling| {
            if !remove(hireling) {
                return true;
            }
            for item in &hireling.inventory.items {
                super::replenish::cancel_replenish_in_map(&mut self.replenish_timers, item);
            }
            false
        });
    }

    /// Allocate item IDs after the player's list, restore equipment and fillers to their saved
    /// slots and queue equip updates. Return worn item IDs in load order.
    pub(crate) fn restore_hireling_items(&mut self, owner_client: usize, merc_guid: u32, records: &[SavedItem], classic_ladder: Option<bool>) -> Vec<u32> {
        let mut inventory = Inventory { client: owner_client, expansion: true, ..Inventory::default() };
        let mut worn = Vec::new();
        for record in records {
            let Some(mut item) = self.create_from_save(record) else { continue };
            if let Some(fillers) = self.socket_fillers(record) {
                item.socketed = fillers;
            }
            let loc = record.body_loc as u8;
            if u8::try_from(record.mode).ok() != Some(mode::EQUIPMENT) {
                self.unported.push((item.guid, "LoadMerc2 hireling record outside a body location"));
                continue;
            }
            if loc == 0 || inventory.items.iter().any(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc) {
                self.unported.push((item.guid, "ServerEquipItemToBodyLoc occupied or missing hireling body location"));
                continue;
            }
            let tables = &self.data.tables;
            if !super::socket::can_wear(tables, &item, &inventory.items, &[])
                || (super::socket::has_restricted_filler(tables, &item)
                    && !self.inventories.iter().any(|owner| owner.client == owner_client && owner.rotw))
            {
                self.unported.push((item.guid, "restricted hireling socket filler"));
                continue;
            }
            item.place_on_body(loc);
            item.flags |= flag::RELOAD;
            inventory.updates.push((item.guid, UPDATE_EQUIPPED));
            if let Some(ladder) = classic_ladder {
                if super::runeword::unresolved_saved_runeword(&self.data.tables, &item) {
                    // The pending equip command takes precedence over removal in the
                    // same update. Keep the removed unit only until that update drains.
                    item.mode = mode::CURSOR;
                    item.flags = (item.flags | flag::REMOVED) & !flag::DISABLED;
                    inventory.removed.push(item);
                    continue;
                }
                super::socket::restore_runeword(&self.data.tables, &mut item, ladder);
            }
            self.refresh_item_and_fillers_replenish(&item, self.current_frame);
            worn.push(item.guid);
            inventory.items.push(item);
        }
        inventory.refresh = !inventory.updates.is_empty();
        self.remove_hireling_inventories(|h| h.guid == merc_guid);
        self.hirelings.push(HirelingInventory { guid: merc_guid, owner_client, inventory });
        worn
    }

    /// The nested socket fillers of `record` as item units in socket mode.
    fn socket_fillers(&mut self, record: &SavedItem) -> Option<Vec<Item>> {
        if record.socketed.is_empty() {
            return None;
        }
        let mut fillers = Vec::new();
        for child in &record.socketed {
            let Some(mut filler) = self.create_from_save(child) else { continue };
            filler.place_in_socket(fillers.len());
            fillers.push(filler);
        }
        Some(fillers)
    }

    /// Recalculate equipment stats when the hireling has an inventory.
    pub(crate) fn recalc_hireling(
        &mut self,
        merc_guid: u32,
        merc_class: i32,
        base_stats: &BTreeMap<u32, i32>,
        extra_bonuses: &BTreeMap<u32, i32>,
        expansion: bool,
    ) -> BTreeMap<u32, i32> {
        let data = std::sync::Arc::clone(&self.data);
        let monster = UnitRef { kind: unit_type::MONSTER, guid: merc_guid, class_id: merc_class };
        let Some(hireling) = self.hirelings.iter_mut().find(|h| h.guid == merc_guid) else {
            return BTreeMap::new();
        };
        recalc_hireling_inventory(&data.tables, &mut hireling.inventory.items, monster, base_stats, extra_bonuses, expansion)
    }

    /// Handle the hireling equipment command (0x61).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn merc_equip_item(
        &mut self,
        client: usize,
        merc_guid: u32,
        merc_class: i32,
        body_loc: u16,
        base_stats: &BTreeMap<u32, i32>,
        extra_bonuses: &BTreeMap<u32, i32>,
        expansion: bool,
    ) -> MercEquipOutcome {
        let noop = |status| MercEquipOutcome { status, merc_sound: None, new_stats: None, schedule_regen: false, fed_potion: None };
        if !expansion {
            return noop(Status::BadParams);
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let monster = UnitRef { kind: unit_type::MONSTER, guid: merc_guid, class_id: merc_class };
        let cursor = self.inventory(client).hand_item().map(|i| self.inventory(client).items[i].clone());

        let Some(cursor_item) = cursor else {
            // An empty cursor requests removal from slots 1 through 10.
            if body_loc == 0 {
                return noop(Status::Ok);
            }
            if body_loc > 10 {
                return noop(Status::BadParams);
            }
            let loc = body_loc as u8;
            let taken = {
                let Some(hireling) = self.hirelings.iter_mut().find(|h| h.guid == merc_guid) else {
                    return noop(Status::BadParams);
                };
                let Some(pos) = hireling.inventory.items.iter().position(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc) else {
                    return noop(Status::BadData);
                };
                hireling.inventory.items.remove(pos)
            };
            self.return_hireling_item(client, merc_guid, taken);
            let new_stats = self.recalc_hireling(merc_guid, merc_class, base_stats, extra_bonuses, expansion);
            return MercEquipOutcome {
                status: Status::Ok,
                merc_sound: None,
                new_stats: Some(new_stats),
                schedule_regen: false,
                fed_potion: None,
            };
        };

        // Ignore quest items on the cursor.
        if tables.item(cursor_item.class_id).is_some_and(|r| r.quest()) {
            return noop(Status::Ok);
        }
        // Unidentified or broken items have no effect.
        if cursor_item.flags & flag::IDENTIFIED == 0 || cursor_item.flags & flag::BROKEN != 0 {
            return noop(Status::Ok);
        }
        // Feed healing, thawing or antidote potions to the hireling.
        if tables.is_hireling_potion(cursor_item.class_id) {
            self.remove_cursor_item(client, cursor_item.guid);
            return MercEquipOutcome {
                status: Status::Ok,
                merc_sound: None,
                new_stats: None,
                schedule_regen: false,
                fed_potion: Some(cursor_item),
            };
        }
        // Check item type against hireling class.
        if !merc_can_equip_type(tables, merc_class, &cursor_item) {
            return MercEquipOutcome { merc_sound: Some(SOUND_MERC_REJECT), ..noop(Status::Ok) };
        }
        // Ensure the hireling has an inventory.
        if !self.hirelings.iter().any(|h| h.guid == merc_guid) {
            self.hirelings.push(HirelingInventory {
                guid: merc_guid,
                owner_client: client,
                inventory: Inventory { client, expansion, ..Inventory::default() },
            });
        }
        let current_stats = self.recalc_hireling(merc_guid, merc_class, base_stats, extra_bonuses, expansion);
        let stat_now = |item_stats: &BTreeMap<u32, i32>, id: u32| -> i32 {
            base_stats
                .get(&id)
                .copied()
                .unwrap_or(0)
                .wrapping_add(extra_bonuses.get(&id).copied().unwrap_or(0))
                .wrapping_add(item_stats.get(&(id << 16)).copied().unwrap_or(0))
        };
        // Check equipment requirements.
        if !check_monster_equip_requirements(
            tables,
            &cursor_item,
            &cursor_item.socketed,
            merc_class,
            stat_now(&current_stats, STAT_LEVEL),
            stat_now(&current_stats, STAT_STRENGTH),
            stat_now(&current_stats, STAT_DEXTERITY),
            expansion,
        ) {
            return MercEquipOutcome { merc_sound: Some(SOUND_MERC_REJECT), ..noop(Status::Ok) };
        }
        // Swap with the equipped item.
        let loc = merc_equip_body_loc(tables, merc_class, &cursor_item);
        if loc == 0 {
            return MercEquipOutcome { merc_sound: Some(SOUND_MERC_SWAP_FAIL), ..noop(Status::Ok) };
        }
        let worn = &self.hirelings.iter().find(|h| h.guid == merc_guid).expect("hireling inventory").inventory.items;
        if !super::socket::can_wear(tables, &cursor_item, worn, &[loc])
            || (super::socket::has_restricted_filler(tables, &cursor_item)
                && !self.inventories.iter().any(|owner| owner.client == client && owner.rotw))
        {
            return MercEquipOutcome { merc_sound: Some(SOUND_MERC_REJECT), ..noop(Status::Ok) };
        }
        let old_pos = worn.iter().position(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc);
        let swapped_old = if let Some(pos) = old_pos {
            let old_item = self.hirelings.iter_mut().find(|h| h.guid == merc_guid).unwrap().inventory.items.remove(pos);
            let after_remove = self.recalc_hireling(merc_guid, merc_class, base_stats, extra_bonuses, expansion);
            // Recheck requirements without the previous item's bonuses.
            if !check_monster_equip_requirements(
                tables,
                &cursor_item,
                &cursor_item.socketed,
                merc_class,
                stat_now(&after_remove, STAT_LEVEL),
                stat_now(&after_remove, STAT_STRENGTH),
                stat_now(&after_remove, STAT_DEXTERITY),
                expansion,
            ) {
                // Restore the previous item and signal the failed swap with sound 0x56.
                let hireling = self.hirelings.iter_mut().find(|h| h.guid == merc_guid).unwrap();
                hireling.inventory.items.insert(pos, old_item);
                let restored_stats = recalc_hireling_inventory(tables, &mut hireling.inventory.items, monster, base_stats, extra_bonuses, expansion);
                return MercEquipOutcome {
                    status: Status::Ok,
                    merc_sound: Some(SOUND_MERC_SWAP_FAIL),
                    new_stats: Some(restored_stats),
                    schedule_regen: false,
                    fed_potion: None,
                };
            }
            Some(old_item)
        } else {
            None
        };

        // Equip a clone on the hireling, remove the player's cursor item and return any previous
        // equipment to the cursor.
        let mut equipped = self.clone_item(&cursor_item);
        equipped.place_on_body(loc);
        equipped.flags |= flag::RELOAD;
        equipped.flags &= !flag::DISABLED;
        let equipped_guid = equipped.guid;
        self.remove_cursor_item(client, cursor_item.guid);
        // The new item starts a full interval even if the original was due soon.
        self.refresh_item_and_fillers_replenish(&equipped, self.current_frame);
        if let Some(old) = swapped_old {
            self.return_hireling_item(client, merc_guid, old);
        }
        {
            let hireling = self.hirelings.iter_mut().find(|h| h.guid == merc_guid).unwrap();
            hireling.inventory.items.push(equipped);
            hireling.inventory.upsert(equipped_guid, UPDATE_EQUIPPED);
        }
        let new_stats = self.recalc_hireling(merc_guid, merc_class, base_stats, extra_bonuses, expansion);
        MercEquipOutcome {
            status: Status::Ok,
            merc_sound: Some(SOUND_MERC_EQUIP_OK),
            new_stats: Some(new_stats),
            schedule_regen: true,
            fed_potion: None,
        }
    }

    /// The cursor copy keeps the vacated equipment cell. Cloning marks only
    /// the original, which stays available for the hireling's unequip update.
    fn return_hireling_item(&mut self, client: usize, merc_guid: u32, mut original: Item) {
        let mut cursor = self.clone_item(&original);
        self.cancel_item_replenish(&original);
        self.refresh_item_and_fillers_replenish(&cursor, self.current_frame);
        cursor.mode = mode::CURSOR;
        original.flags |= flag::REMOVED | FLAG_MAGICAL;
        let hireling = self.hirelings.iter_mut().find(|h| h.guid == merc_guid).unwrap();
        hireling.inventory.upsert(original.guid, UPDATE_TAKEN);
        hireling.inventory.removed.push(original);
        let player = self.inventory(client);
        player.upsert(cursor.guid, UPDATE_TO_CURSOR);
        player.items.push(cursor);
    }

    /// Clearing the cursor is a direct owner message. Returning an item to the
    /// cursor queues its own inventory refresh.
    fn remove_cursor_item(&mut self, client: usize, guid: u32) {
        let inv = self.inventory(client);
        let Some(pos) = inv.items.iter().position(|i| i.guid == guid && i.mode == mode::CURSOR) else {
            return;
        };
        let mut item = inv.items.remove(pos);
        inv.direct.push(ServerMessage::ClearCursor(s2c::ClearCursor { unit_type: UNIT_PLAYER, unit_id: inv.player_guid }).encode());
        item.flags |= flag::REMOVED;
        let removed = item.clone();
        inv.removed.push(item);
        self.cancel_item_replenish(&removed);
    }

    pub(crate) fn pending_hireling_inventory(&self, merc_guid: u32) -> Option<&HirelingInventory> {
        self.hirelings.iter().find(|h| h.guid == merc_guid && h.inventory.refresh && !h.inventory.updates.is_empty())
    }

    /// The owner receives one requirements check after the whole equipment list.
    pub(crate) fn hireling_packets(&self, merc_guid: u32, client: usize) -> Vec<Vec<u8>> {
        let Some(hireling) = self.pending_hireling_inventory(merc_guid).filter(|h| h.owner_client == client) else { return Vec::new() };
        let mut packets = observer_item_packets(&self.data.tables, &hireling.inventory, (UNIT_MONSTER, merc_guid));
        packets.push(ServerMessage::Relator2(s2c::Relator2 { unit_type: UNIT_MONSTER, unit_id: merc_guid, ..Default::default() }).encode());
        packets
    }

    /// Items worn by the hireling.
    pub(crate) fn hireling_items(&self, merc_guid: u32) -> &[Item] {
        self.hirelings.iter().find(|h| h.guid == merc_guid).map_or(&[], |h| &h.inventory.items)
    }

    /// Keep a detached hireling's equipment queue until its first room update.
    pub(crate) fn set_hireling_placed(&mut self, guid: u32, placed: bool) {
        if let Some(hireling) = self.hirelings.iter_mut().find(|h| h.guid == guid) {
            hireling.inventory.refresh = placed && !hireling.inventory.updates.is_empty();
        }
    }

    /// Finish hireling inventory updates for the frame.
    pub(crate) fn end_hireling_frame(&mut self) {
        for hireling in &mut self.hirelings {
            let inventory = &mut hireling.inventory;
            if !inventory.refresh {
                continue;
            }
            for &(guid, _) in &inventory.updates {
                if let Some(item) = inventory.items.iter_mut().find(|i| i.guid == guid) {
                    item.flags &= !super::pickup::END_OF_UPDATE_CLEARED_FLAGS;
                }
            }
            inventory.updates.clear();
            inventory.removed.clear();
            inventory.refresh = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::affix::ModList;
    use crate::item::generate;
    use crate::item::ground::LootData;

    fn installed_data() -> std::sync::Arc<LootData> {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open archives");
        std::sync::Arc::new(LootData::load(&mut archives).expect("load loot data"))
    }

    fn item_of(loot: &mut Loot, code: &[u8; 4], flags: u32) -> Item {
        let data = std::sync::Arc::clone(&loot.data);
        let class_id = data.tables.class_from_code(u32::from_le_bytes(*code)).expect("item code");
        let ctx = generate::GenContext {
            class_id,
            quality: 2,
            file_index: 0,
            flags: flag::IDENTIFIED | 0x2,
            item_level: 10,
            pos: (0, 0),
            item_format: 0x65,
            expansion: true,
            difficulty: 0,
            closed_non_ladder: false,
            source_class: Some(1),
            source_is_player: true,
        };
        let mut item = generate::create_item_instance(&data.tables, &mut loot.rng, &ctx).expect("item");
        item.flags = flags;
        item.mods.clear();
        item.socketed.clear();
        item
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn hireling_cursor_equip_sends_body_cell_and_temporary_reload() {
        use d2_items::items::{BodyLoc, ItemAction, ItemLocation, decode_item_packet};

        let mut loot = Loot::new(installed_data(), 11);
        let mut bow = item_of(&mut loot, b"sbw ", flag::IDENTIFIED);
        bow.mode = mode::CURSOR;
        loot.inventory(0).items.push(bow);
        let base = BTreeMap::from([(STAT_LEVEL, 10), (STAT_STRENGTH, 50), (STAT_DEXTERITY, 50)]);
        let merc = 901;
        let outcome = loot.merc_equip_item(0, merc, merc_class::ROGUE, 0, &base, &BTreeMap::new(), true);
        assert_eq!(outcome.merc_sound, Some(SOUND_MERC_EQUIP_OK));

        let packets = loot.hireling_packets(merc, 0);
        let [packet, requirements] = packets.as_slice() else { panic!("expected the hireling item followed by its requirements check") };
        let check = s2c::Relator2 { unit_type: UNIT_MONSTER, unit_id: merc, ..Default::default() };
        assert_eq!(*requirements, ServerMessage::Relator2(check).encode());
        assert!(loot.hireling_packets(merc, 1).is_empty());
        let (equip, _) = decode_item_packet(packet).unwrap().unwrap();
        assert_eq!(equip.action, ItemAction::Equip);
        assert_eq!(equip.item.location, Some(ItemLocation::Stored { body_loc: BodyLoc::RightArm, x: 4, y: 0, page: None }));
        assert_ne!(equip.item.flags.unwrap().0 & flag::RELOAD, 0);
        loot.end_hireling_frame();
        assert_eq!(loot.hireling_items(merc)[0].flags & flag::RELOAD, 0);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn hireling_removal_and_swap_preserve_the_cell_and_mark_only_the_original() {
        use d2_items::items::{BodyLoc, ItemAction, ItemLocation, decode_item_packet};

        let data = installed_data();
        let base = BTreeMap::from([(STAT_LEVEL, 10), (STAT_STRENGTH, 50), (STAT_DEXTERITY, 50)]);
        let merc = 901;
        for swap in [false, true] {
            let mut loot = Loot::new(data.clone(), 11);
            let mut bow = item_of(&mut loot, b"sbw ", flag::IDENTIFIED);
            bow.mode = mode::CURSOR;
            loot.inventory(0).items.push(bow);
            loot.merc_equip_item(0, merc, merc_class::ROGUE, 0, &base, &BTreeMap::new(), true);
            loot.end_frame();
            if swap {
                let mut replacement = item_of(&mut loot, b"sbw ", flag::IDENTIFIED);
                replacement.mode = mode::CURSOR;
                loot.inventory(0).items.push(replacement);
            }
            loot.merc_equip_item(0, merc, merc_class::ROGUE, 4, &base, &BTreeMap::new(), true);

            let owner = loot.updated_item_packets(0, 1);
            let gear = loot.hireling_packets(merc, 0);
            let (cursor, _) = decode_item_packet(&owner[0]).unwrap().unwrap();
            let (taken, _) = decode_item_packet(&gear[0]).unwrap().unwrap();
            let cell = Some(ItemLocation::Stored { body_loc: BodyLoc::RightArm, x: 4, y: 0, page: None });
            assert_eq!(cursor.action, ItemAction::ToCursor);
            assert_eq!(cursor.item.location, cell);
            assert_eq!(taken.action, ItemAction::Unequip);
            assert_eq!(taken.item.location, cell);
            let mask = FLAG_MAGICAL | flag::REMOVED;
            assert_eq!(cursor.item.flags.unwrap().0 & mask, 0);
            assert_eq!(taken.item.flags.unwrap().0 & mask, mask);
            assert!(loot.hireling_packets(merc, 1).is_empty());
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn equipping_a_hireling_restarts_repair_on_the_new_item() {
        use crate::item::{generate::stat, replenish::STAT_REPLENISH_DURABILITY};

        let mut loot = Loot::new(installed_data(), 11);
        let mut armor = item_of(&mut loot, b"qui ", flag::IDENTIFIED);
        armor.mode = mode::CURSOR;
        armor.set(stat::DURABILITY, 5);
        let mut mods = ModList { flags: 0x40, ..ModList::default() };
        mods.add(STAT_REPLENISH_DURABILITY, 0, 10);
        armor.mods.push(mods);
        let old = armor.guid;
        loot.refresh_item_replenish(&armor, 100);
        loot.inventory(0).items.push(armor);
        loot.current_frame = 300;
        let base = BTreeMap::from([(STAT_LEVEL, 10), (STAT_STRENGTH, 50), (STAT_DEXTERITY, 50)]);
        let merc = 901;
        let outcome = loot.merc_equip_item(0, merc, merc_class::ROGUE, 0, &base, &BTreeMap::new(), true);
        assert_eq!(outcome.merc_sound, Some(SOUND_MERC_EQUIP_OK));
        let guid = loot.hireling_items(merc)[0].guid;
        assert_ne!(guid, old);
        assert!(!loot.replenish_timers.contains_key(&old));
        assert_eq!(loot.replenish_timers[&guid], 551);
        assert!(loot.tick_replenish(351).is_empty());
        assert_eq!(loot.hireling_items(merc)[0].stat(stat::DURABILITY), 5);
        assert!(loot.tick_replenish(551).is_empty());
        assert_eq!(loot.hireling_items(merc)[0].stat(stat::DURABILITY), 6);
        loot.merc_equip_item(0, merc, merc_class::ROGUE, 3, &base, &BTreeMap::new(), true);
        assert!(!loot.replenish_timers.contains_key(&guid));
        let cursor_guid = loot.inventory(0).items[0].guid;
        assert_ne!(cursor_guid, guid);
        assert_eq!(loot.inventory(0).items[0].stat(stat::DURABILITY), 6);
        assert_eq!(loot.replenish_timers.get(&cursor_guid), Some(&(551 + 251)));
        assert!(loot.tick_replenish(551 + 250).is_empty());
        assert_eq!(loot.inventory(0).items[0].stat(stat::DURABILITY), 6);
        let ticks = loot.tick_replenish(551 + 251);
        assert_eq!(ticks.len(), 1);
        assert_eq!((ticks[0].client, ticks[0].guid, ticks[0].stat_id, ticks[0].value), (0, cursor_guid, stat::DURABILITY, 7));
        assert_eq!(loot.inventory(0).items[0].stat(stat::DURABILITY), 7);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn unequipping_and_swapping_socketed_hireling_items_manages_parent_and_filler_timers() {
        use crate::item::{generate::stat, replenish::STAT_REPLENISH_DURABILITY};

        let mut loot = Loot::new(installed_data(), 12);
        let make_socketed = |loot: &mut Loot, dur: i32, rate: i32| {
            let mut armor = item_of(loot, b"qui ", flag::IDENTIFIED | flag::SOCKETED);
            armor.mode = mode::CURSOR;
            armor.set(stat::MAXDURABILITY, 20);
            armor.set(stat::DURABILITY, dur);
            armor.set(stat::ITEM_NUMSOCKETS, 1);
            let mut mods = ModList { flags: 0x40, ..ModList::default() };
            mods.add(STAT_REPLENISH_DURABILITY, 0, rate);
            armor.mods.push(mods);
            let mut gem = item_of(loot, b"gcv ", flag::IDENTIFIED);
            gem.place_in_socket(0);
            let mut gem_mods = ModList { flags: 0x40, ..ModList::default() };
            gem_mods.add(STAT_REPLENISH_DURABILITY, 0, 20);
            gem.mods.push(gem_mods);
            armor.socketed.push(gem);
            armor
        };

        let first = make_socketed(&mut loot, 5, 10);
        let first_old = first.guid;
        let first_old_filler = first.socketed[0].guid;
        loot.refresh_item_and_fillers_replenish(&first, 100);
        loot.inventory(0).items.push(first);
        loot.current_frame = 300;
        let base = BTreeMap::from([(STAT_LEVEL, 10), (STAT_STRENGTH, 50), (STAT_DEXTERITY, 50)]);
        let merc = 902;

        // Equip onto hireling: old cursor + filler timers cleared, new merc + filler timers armed.
        let outcome = loot.merc_equip_item(0, merc, merc_class::ROGUE, 0, &base, &BTreeMap::new(), true);
        assert_eq!(outcome.merc_sound, Some(SOUND_MERC_EQUIP_OK));
        let merc_first = loot.hireling_items(merc)[0].guid;
        let merc_first_filler = loot.hireling_items(merc)[0].socketed[0].guid;
        assert!(!loot.replenish_timers.contains_key(&first_old));
        assert!(!loot.replenish_timers.contains_key(&first_old_filler));
        // Combined rate = 10 (armor) + 20 (filler) = 30 -> 2500 / 30 + 1 = 84.
        assert_eq!(loot.replenish_timers.get(&merc_first), Some(&(300 + 84)));
        assert_eq!(loot.replenish_timers.get(&merc_first_filler), Some(&(300 + 126)));

        // Swap with a second cursor armor: old merc + filler and old second cursor + filler cleared,
        // new merc armor + filler and returned first cursor armor + filler armed at frame 400.
        let second = make_socketed(&mut loot, 7, 10);
        let second_old = second.guid;
        let second_old_filler = second.socketed[0].guid;
        loot.refresh_item_and_fillers_replenish(&second, 350);
        loot.inventory(0).items.push(second);
        loot.current_frame = 400;
        let swap = loot.merc_equip_item(0, merc, merc_class::ROGUE, 0, &base, &BTreeMap::new(), true);
        assert_eq!(swap.merc_sound, Some(SOUND_MERC_EQUIP_OK));
        assert!(!loot.replenish_timers.contains_key(&merc_first));
        assert!(!loot.replenish_timers.contains_key(&merc_first_filler));
        assert!(!loot.replenish_timers.contains_key(&second_old));
        assert!(!loot.replenish_timers.contains_key(&second_old_filler));
        let merc_second = loot.hireling_items(merc)[0].guid;
        let merc_second_filler = loot.hireling_items(merc)[0].socketed[0].guid;
        let returned_cursor = loot.inventory(0).items[0].guid;
        let returned_filler = loot.inventory(0).items[0].socketed[0].guid;
        assert_eq!(loot.replenish_timers.get(&merc_second), Some(&(400 + 84)));
        assert_eq!(loot.replenish_timers.get(&merc_second_filler), Some(&(400 + 126)));
        assert_eq!(loot.replenish_timers.get(&returned_cursor), Some(&(400 + 84)));
        assert_eq!(loot.replenish_timers.get(&returned_filler), Some(&(400 + 126)));
    }

    /// Check hireling item types, swaps, requirements and equipment recalculation.
    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_hireling_recalc_and_equip_requirements() {
        let data = installed_data();
        let tables = &data.tables;
        let mut loot = Loot::new(std::sync::Arc::clone(&data), 11);

        // 1. Allowed types for each hireling class.
        let armor = item_of(&mut loot, b"qui ", flag::IDENTIFIED);
        let helm = item_of(&mut loot, b"cap ", flag::IDENTIFIED);
        let bow = item_of(&mut loot, b"sbw ", flag::IDENTIFIED);
        let spear = item_of(&mut loot, b"spr ", flag::IDENTIFIED);
        let polearm = item_of(&mut loot, b"bar ", flag::IDENTIFIED);
        let shield = item_of(&mut loot, b"buc ", flag::IDENTIFIED);
        let sword_1h = item_of(&mut loot, b"ssd ", flag::IDENTIFIED);
        let sword_2h = item_of(&mut loot, b"2hs ", flag::IDENTIFIED);
        let axe_1h = item_of(&mut loot, b"hax ", flag::IDENTIFIED);
        let axe_2h = item_of(&mut loot, b"lax ", flag::IDENTIFIED);
        let primal = item_of(&mut loot, b"ba1 ", flag::IDENTIFIED);

        // All merc classes accept armor and helm.
        for cls in [merc_class::ROGUE, merc_class::DESERT, merc_class::IRON_WOLF, merc_class::BARB_AXE, merc_class::BARB_SWORD] {
            assert!(merc_can_equip_type(tables, cls, &armor), "cls {cls:#x} armor");
            assert!(merc_can_equip_type(tables, cls, &helm), "cls {cls:#x} helm");
        }
        // Rogue: bow only.
        assert!(merc_can_equip_type(tables, merc_class::ROGUE, &bow));
        assert!(!merc_can_equip_type(tables, merc_class::ROGUE, &axe_1h));
        assert!(!merc_can_equip_type(tables, merc_class::ROGUE, &spear));
        // Desert: spear + polearm.
        assert!(merc_can_equip_type(tables, merc_class::DESERT, &spear));
        assert!(merc_can_equip_type(tables, merc_class::DESERT, &polearm));
        assert!(!merc_can_equip_type(tables, merc_class::DESERT, &bow));
        // Iron Wolf: shield (routed to left arm 5) + 1H sword (right arm 4), no 2H sword.
        assert!(merc_can_equip_type(tables, merc_class::IRON_WOLF, &shield));
        assert!(merc_can_equip_type(tables, merc_class::IRON_WOLF, &sword_1h));
        assert!(!merc_can_equip_type(tables, merc_class::IRON_WOLF, &sword_2h));
        assert_eq!(merc_equip_body_loc(tables, merc_class::IRON_WOLF, &shield), 5);
        assert_eq!(merc_equip_body_loc(tables, merc_class::IRON_WOLF, &sword_1h), 4);
        // Barbarian 0x230: 1H axe + primal helm; 0x231: 1H/2H sword + primal helm.
        assert!(merc_can_equip_type(tables, merc_class::BARB_AXE, &axe_1h));
        assert!(!merc_can_equip_type(tables, merc_class::BARB_AXE, &axe_2h));
        assert!(merc_can_equip_type(tables, merc_class::BARB_AXE, &primal));
        assert!(merc_can_equip_type(tables, merc_class::BARB_SWORD, &sword_1h));
        assert!(merc_can_equip_type(tables, merc_class::BARB_SWORD, &sword_2h));
        assert!(merc_can_equip_type(tables, merc_class::BARB_SWORD, &primal));

        // 2. Only Act V barbarians can wear a primal helm.
        assert!(check_monster_equip_requirements(tables, &primal, &[], merc_class::BARB_SWORD, 10, 80, 50, true));
        assert!(!check_monster_equip_requirements(tables, &primal, &[], merc_class::ROGUE, 10, 80, 50, true));

        // 3. Gothic Plate needs 70 strength. At 50 base strength a +25 helm enables it. A socketed
        // chipped amethyst also contributes strength.
        let mut gth = item_of(&mut loot, b"gth ", flag::IDENTIFIED);
        gth.mode = mode::EQUIPMENT;
        gth.body_loc = 3;
        gth.set(31, 130); // base AC 130
        let base = BTreeMap::from([(STAT_LEVEL, 10), (STAT_STRENGTH, 50), (STAT_DEXTERITY, 50)]);
        let extra = BTreeMap::new();
        let monster = UnitRef { kind: unit_type::MONSTER, guid: 900, class_id: merc_class::ROGUE };
        let mut worn = vec![gth.clone()];
        let stats_without_helm = recalc_hireling_inventory(tables, &mut worn, monster, &base, &extra, true);
        assert_ne!(worn[0].flags & flag::DISABLED, 0, "gth disabled when merc str 50 < 70");
        assert_eq!(stats_without_helm.get(&(31 << 16)).copied().unwrap_or(0), 0, "disabled gth contributes 0 AC");

        let mut str_helm = item_of(&mut loot, b"cap ", flag::IDENTIFIED);
        str_helm.mode = mode::EQUIPMENT;
        str_helm.body_loc = 1;
        str_helm.set(31, 5);
        let mut m = ModList { state: 0, flags: 0x40, stats: Vec::new() };
        m.add(STAT_STRENGTH, 0, 25);
        str_helm.mods.push(m);
        let mut gem = item_of(&mut loot, b"gcv ", flag::IDENTIFIED);
        gem.mode = mode::SOCKETED;
        str_helm.socketed.push(gem);
        // Place the armor before the helm. The second pass enables the armor once the helm adds 25
        // strength.
        let mut both = vec![worn[0].clone(), str_helm];
        let stats_with_helm = recalc_hireling_inventory(tables, &mut both, monster, &base, &extra, true);
        assert_eq!(both[0].flags & flag::DISABLED, 0, "gth re-enabled once helm raises str to 75+");
        assert_eq!(stats_with_helm.get(&(31 << 16)).copied().unwrap_or(0), 135, "helm (5) + gth (130) AC applied");
        assert!(
            stats_with_helm.get(&(STAT_STRENGTH << 16)).copied().unwrap_or(0) >= 28,
            "helm +25 str + chipped amethyst helm +3 str applied: {stats_with_helm:?}"
        );

        // 4. Removing a strength bonus can invalidate the incoming item. A failed swap keeps the
        // old item equipped and plays sound 0x56.
        let mut high_req_helm = item_of(&mut loot, b"fhl ", flag::IDENTIFIED); // Full Helm reqstr 41
        high_req_helm.mode = mode::CURSOR;
        let low_base = BTreeMap::from([(STAT_LEVEL, 10), (STAT_STRENGTH, 20), (STAT_DEXTERITY, 50)]);
        // Merc starts wearing str_helm (+25 str -> total 45 >= 41 for fhl).
        let merc_guid = 901;
        let mut merc_inv = Inventory { client: 0, expansion: true, ..Inventory::default() };
        merc_inv.items.push(both[1].clone());
        loot.hirelings.push(HirelingInventory { guid: merc_guid, owner_client: 0, inventory: merc_inv });
        loot.inventory(0).player_guid = 1;
        loot.inventory(0).items.push(high_req_helm);
        let outcome = loot.merc_equip_item(0, merc_guid, merc_class::ROGUE, 0, &low_base, &extra, true);
        assert_eq!(outcome.merc_sound, Some(SOUND_MERC_SWAP_FAIL), "removing str helm drops str 45 -> 20 < 41: swap fails with 0x56");
        assert_eq!(loot.hireling_items(merc_guid).len(), 1, "old str helm restored onto merc");
        assert_eq!(loot.hireling_items(merc_guid)[0].code, u32::from_le_bytes(*b"cap "));
    }
}
