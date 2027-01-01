//! Save a `JM` header and root count, then inventory items in list order except the arms and
//! cursor. Write arms next, primary weapon first or right before left, then the cursor. Socket fillers
//! follow each parent outside the root count.
//!
//! Restore fresh units by saved mode. Place stored items on their own grids, check equipment fit
//! before applying stats and use the saved horizontal coordinate as the belt slot. Queue placed
//! roots in load order. Socket fillers apply their modifiers and request a parent reload.
//!
//! Discard unplaceable parents with their children. Children of a placed parent follow their own
//! mode, so only socket records go into the parent.

use std::ops::Range;

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::item_codec::{Extended, Item as SavedItem, Quality, grouped};
use d2_save::item_save::ItemSaveTables;

use super::affix::{ModList, SET_STATES};
use super::equip::Wearer;
use super::generate::{self, Item, flag, mode, stat};
use super::ground::Loot;
use super::inventory_grid::Footprint;
use super::pickup::{UNIT_PLAYER, UPDATE_EQUIPPED, UPDATE_PUT_IN_BELT, UPDATE_PUT_IN_CONTAINER, Update};
use super::serialize::{self, action};
use super::tables::{ItemTables, item_type};

/// Restored items start without the new flag.
const LOADED_CLEARED_FLAGS: u32 = flag::NEW;
/// Valid belt slots.
const BELT_SLOTS: i32 = 16;
/// Stashed items do not apply bonuses to their owner.
pub(super) const PAGE_STASH: u8 = 4;
/// The partner's trade grid preserves the hand item.
const PAGE_TRADE_GRID_1: u8 = 1;
/// The player's trade grid adds the item to the offer.
const PAGE_TRADE_GRID_2: u8 = 2;
/// The 0x77 action of a trade that finds no player partner.
const TRADE_NO_PARTNER: u8 = 0x0C;
/// Right and left arm slots.
const BODY_RIGHT_ARM: u8 = 4;
const BODY_LEFT_ARM: u8 = 5;
/// Cursor placement action for 0x9C.
const UPDATE_TO_CURSOR: Update = Update::Ex(action::TO_CURSOR);

/// Which placement changes still need to be accounted for on the comparison copy.
enum RestoreCheck {
    Settled,
    PendingUpdates,
    PendingEquipment,
}

impl Loot {
    /// Serialize the player's inventory list.
    pub(crate) fn carried_item_list(&mut self, client: usize) -> Vec<u8> {
        let inventory = self.inventory(client);
        let (items, primary) = (inventory.items.clone(), inventory.primary_weapon);
        self.item_list(&items, primary)
    }

    /// Write the hireling's `JM` list in player inventory order, including an empty list when
    /// needed.
    pub(crate) fn hireling_item_list(&mut self, merc_guid: u32) -> Vec<u8> {
        let (items, primary) = self
            .hirelings
            .iter()
            .find(|h| h.guid == merc_guid)
            .map(|h| (h.inventory.items.clone(), h.inventory.primary_weapon))
            .unwrap_or_default();
        self.item_list(&items, primary)
    }

    /// Stage one equipped root and its sockets for the save writer. A failed serialization
    /// leaves an empty list, clearing the golem's presence flag.
    pub(crate) fn golem_item_list(&mut self, item: &Item) -> Vec<u8> {
        self.item_list(std::slice::from_ref(item), None)
    }

    /// Write a corpse's `JM` inventory list or return `None` for an unknown corpse.
    pub(crate) fn corpse_item_list(&mut self, guid: u32) -> Option<Vec<u8>> {
        let inventory = &self.corpses.iter().find(|body| body.guid == guid)?.inventory;
        let (items, primary) = (inventory.items.clone(), inventory.primary_weapon);
        Some(self.item_list(&items, primary))
    }

    /// Serialize one inventory in save order.
    fn item_list(&mut self, items: &[Item], primary: Option<u32>) -> Vec<u8> {
        let tables = &self.data.tables;
        let arm = |i: &Item| i.mode == mode::EQUIPMENT && (i.body_loc == BODY_RIGHT_ARM || i.body_loc == BODY_LEFT_ARM);
        let mut order: Vec<&Item> = items.iter().filter(|i| i.mode != mode::CURSOR && !arm(i)).collect();
        let arm_item = |loc: u8| items.iter().find(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc);
        // Loading equips in stream order. The first usable weapon normally stays primary.
        let arms = if super::stats::equipped_weapon(tables, items, primary).is_some_and(|item| item.body_loc == BODY_LEFT_ARM) {
            [BODY_LEFT_ARM, BODY_RIGHT_ARM]
        } else {
            [BODY_RIGHT_ARM, BODY_LEFT_ARM]
        };
        order.extend(arms.into_iter().filter_map(arm_item));
        order.extend(items.iter().filter(|i| i.mode == mode::CURSOR).take(1));
        let mut records = Vec::new();
        let mut unported = Vec::new();
        for item in order {
            match serialize::serialize_item_save(tables, item) {
                Some(record) => records.push(record),
                None => unported.push((item.guid, "item serialization (affix stat lists)")),
            }
        }
        self.unported.extend(unported);
        let mut out = b"JM".to_vec();
        out.extend_from_slice(&(records.len() as u16).to_le_bytes());
        for record in records {
            out.extend(record);
        }
        out
    }

    /// Restore decoded records and gold to the player's inventory. Remove unresolved runewords
    /// after loading their records.
    pub(crate) fn restore_carried(&mut self, client: usize, records: &[SavedItem], gold: i32) -> Vec<RestoredRecord> {
        self.restore_list(client, records, gold, None)
    }

    /// Restore a player or corpse inventory, updating the owner's item skill and sending 0x22 for
    /// placed books and scrolls.
    pub(crate) fn restore_loaded(&mut self, client: usize, records: &[SavedItem], gold: i32, owner: u32) -> Vec<RestoredRecord> {
        self.restore_list(client, records, gold, Some(owner))
    }

    fn restore_list(&mut self, client: usize, records: &[SavedItem], gold: i32, apply: Option<u32>) -> Vec<RestoredRecord> {
        let inventory = self.inventory(client);
        inventory.gold = gold;
        inventory.gold_synced = gold;
        let stream = record_stream(records);
        let count = list_count(&stream);
        let mut restored = Vec::new();
        let mut at = 0;
        for _ in 0..count {
            let Some(&record) = stream.get(at) else { break };
            let index = at;
            at += 1;
            // Free the unit if placement fails.
            let parent = self.create_from_save(record).and_then(|item| {
                let guid = item.guid;
                self.restore_item_to_unit(client, item, record, None, apply).then_some(guid)
            });
            if let Some(guid) = parent {
                restored.push(RestoredRecord::new(guid, index, self.inventory(client).direct.len()));
            }
            for _ in 0..used_sockets(record) {
                let Some(&child) = stream.get(at) else { break };
                let child_index = at;
                at += 1;
                // Each record is created; without a placed parent it is freed at once.
                let Some(item) = self.create_from_save(child) else { continue };
                let Some(parent) = parent else { continue };
                let guid = item.guid;
                // Unplaced items never join the player's inventory.
                if !self.restore_item_to_unit(client, item, child, Some(parent), apply) {
                    continue;
                }
                if child.mode == d2_items::item_codec::MODE_SOCKETED {
                    if let Some(entry) = restored.iter_mut().find(|r| r.guid == parent) {
                        entry.socketed.push(child_index);
                    }
                } else {
                    restored.push(RestoredRecord::new(guid, child_index, self.inventory(client).direct.len()));
                }
            }
            if let Some(root) = parent {
                self.drop_unresolved_runeword(client, root);
            }
        }
        // Nested socket records beyond the list count are unsupported.
        if at < stream.len() {
            self.unported.push((0, "PlayerSaveLoadItemListFromStream records past the list count (records nested in a socket record)"));
        }
        restored
    }

    /// Place by saved mode and apply eligible stored or belted items to the owner. Return whether
    /// placement succeeded.
    fn restore_item_to_unit(&mut self, client: usize, mut item: Item, record: &SavedItem, parent: Option<u32>, apply: Option<u32>) -> bool {
        if record.mode == d2_items::item_codec::MODE_SOCKETED {
            let data = std::sync::Arc::clone(&self.data);
            let tables = &data.tables;
            // Socket records need a parent and apply gems.txt modifiers when inserted.
            let inventory = self.inventory(client);
            let Some(index) = parent.and_then(|g| inventory.position(g)) else {
                return false;
            };
            if !super::socket::can_insert(tables, inventory, &inventory.items[index], &item) {
                return false;
            }
            let parent = &mut inventory.items[index];
            let gem_apply_type = tables.item(parent.class_id).map_or(0, |r| r.gem_apply_type());
            item.place_in_socket(parent.socketed.len());
            super::affix::apply_gem_stats(tables, &mut item, gem_apply_type);
            // Attaching saved fillers alone does not request a parent reload.
            // Equipment placement and runeword activation set it independently.
            let filler = item.clone();
            parent.socketed.push(item);
            let updated = parent.clone();
            self.refresh_item_replenish(&filler, self.current_frame);
            self.refresh_item_replenish(&updated, self.current_frame);
            return true;
        }
        item.mode = u8::try_from(record.mode).unwrap_or(u8::MAX);
        if item.mode == mode::CONTAINER {
            item.page = (record.page as u8).wrapping_sub(1);
        }
        // Classic saves encode a body slot on every carried root. Only the
        // equipment mode occupies that slot or applies its equipment bonuses.
        if item.mode == mode::EQUIPMENT || !self.inventory(client).native {
            item.body_loc = record.body_loc as u8;
        }
        self.restore_root(client, item, apply)
    }

    /// Place a decoded root or a copy of a native trade backup with its sockets intact.
    pub(super) fn restore_root(&mut self, client: usize, mut item: Item, apply: Option<u32>) -> bool {
        let guid = item.guid;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let row = tables.item(item.class_id).expect("resolved base");
        let size = (i32::from(row.inv_width()).max(1), i32::from(row.inv_height()).max(1));
        let page = item.page;
        let inventory = self.inventory(client);
        if !inventory.rotw && (tables.restricted_filler(item.item_type) || super::socket::has_restricted_filler(tables, &item)) {
            return false;
        }
        let (x, y) = item.pos;
        let mut trade_add = false;
        let mut displaced_hand = None;
        let update = match item.mode {
            mode::CONTAINER => {
                // Check the saved coordinates against the page grid.
                let grid = inventory.class_id.and_then(|class| inventory.page_grid(tables, class, page));
                if grid.is_none() && (tables.inventory_grids.is_native() || inventory.class_id.is_some_and(|class| class >= 7)) {
                    return false;
                }
                let footprint = Footprint::new((x, y), size);
                if grid.is_some_and(|grid| !footprint.fits(grid)) {
                    return false;
                }
                let overlaps = inventory.items.iter().any(|other| {
                    if other.mode != mode::CONTAINER || other.page != page {
                        return false;
                    }
                    let other_row = tables.item(other.class_id);
                    let other_size = other_row.map_or((1, 1), |r| (i32::from(r.inv_width()).max(1), i32::from(r.inv_height()).max(1)));
                    footprint.overlaps(Footprint::new(other.pos, other_size))
                });
                if overlaps {
                    return false;
                }
                // Outside trade grid 1, remove the previous hand item from the player.
                if page != PAGE_TRADE_GRID_1 {
                    displaced_hand = release_hand_item(inventory);
                }
                // Include items placed on trade grid 2 in the offer.
                trade_add = page == PAGE_TRADE_GRID_2;
                item.mode = mode::CONTAINER;
                item.page = page;
                item.pos = (x, y);
                UPDATE_PUT_IN_CONTAINER
            }
            mode::EQUIPMENT => {
                let loc = item.body_loc;
                let class = inventory.class_id.unwrap_or(0);
                // Check slot fit and pairing before applying attribute requirements.
                if loc == 0 || super::equip::equip_action_skip_requirements(tables, loc, &item, &inventory.items, class) != 1 {
                    return false;
                }
                item.place_on_body(loc);
                item.flags |= flag::RELOAD;
                item.flags &= !flag::DISABLED;
                UPDATE_EQUIPPED
            }
            mode::BELT if (0..BELT_SLOTS).contains(&x) => {
                // Require an empty belt slot and a beltable one-cell item.
                let beltable = tables.item_type_row(item.item_type).is_some_and(|t| t.beltable());
                if !beltable || size != (1, 1) || inventory.items.iter().any(|i| i.mode == mode::BELT && i.pos.0 == x) {
                    return false;
                }
                item.mode = mode::BELT;
                item.page = generate::PAGE_NONE;
                item.pos = (x, 0);
                UPDATE_PUT_IN_BELT
            }
            mode::CURSOR => {
                // Replace the hand item but keep the earlier item's cursor command queued.
                displaced_hand = release_hand_item(inventory);
                item.mode = mode::CURSOR;
                item.page = generate::PAGE_NONE;
                item.pos = (x, y);
                UPDATE_TO_CURSOR
            }
            // Any other mode is not restored.
            _ => return false,
        };
        // Outside swap slots remember the previous weapon before updating the primary weapon.
        let body_equip = item.mode == mode::EQUIPMENT && !matches!(item.body_loc, 11 | 12);
        if body_equip && let Some(weapon) = super::stats::equipped_weapon(tables, &inventory.items, inventory.primary_weapon) {
            inventory.weapon_guid = Some(weapon.guid);
        }
        let placed = body_equip.then(|| item.clone());
        let replenish = item.clone();
        // Apply belt and non-stash storage items to their owner.
        let applied = (item.mode == mode::CONTAINER && item.page != PAGE_STASH) || item.mode == mode::BELT;
        let applied = apply.filter(|_| applied).map(|owner| (owner, item.clone()));
        inventory.updates.push((guid, update));
        inventory.items.push(item);
        if let Some(placed) = placed {
            super::stats::update_primary_weapon(tables, inventory, &placed);
            inventory.validate_skills = true;
        }
        let mut skill_unported = Vec::new();
        if let Some((owner, placed)) = applied {
            inventory.update_item_skill(tables, &data.skill_rules, owner, true, &placed, &mut skill_unported);
        }
        inventory.refresh = true;
        if trade_add {
            // A loading player interacts with no one, so the trade finds no partner: 0x77 0x0C
            // to the player.
            inventory.direct.push(ServerMessage::TradeAction(s2c::TradeAction { action: TRADE_NO_PARTNER }).encode());
        }
        self.unported.extend(skill_unported);
        if let Some(displaced) = displaced_hand {
            self.cancel_item_replenish(&displaced);
        }
        // Restart durability and quantity timers.
        self.refresh_item_and_fillers_replenish(&replenish, self.current_frame);
        true
    }

    /// Validate the original list before adding any newly eligible bonuses. When
    /// the wearer is known, settle equipment before sending the first owner update.
    pub(crate) fn prepare_restored_player(
        &mut self,
        client: usize,
        restored: &mut [RestoredRecord],
        records: &[SavedItem],
        saved_list: &[u8],
        ladder: bool,
        wearer: Option<&Wearer>,
    ) -> bool {
        let check = if wearer.is_some() { RestoreCheck::PendingEquipment } else { RestoreCheck::PendingUpdates };
        if !self.check_restored_items(client, restored, records, saved_list, check) {
            return false;
        }
        self.activate_restored_runewords(client, ladder, restored);
        if let Some(wearer) = wearer {
            super::stats::recheck_saved_equipment(self, client, wearer);
        }
        true
    }

    pub(super) fn activate_restored_runewords(&mut self, client: usize, ladder: bool, restored: &mut [RestoredRecord]) {
        let data = std::sync::Arc::clone(&self.data);
        let mut activated = Vec::new();
        for item in &mut self.inventory(client).items {
            let mut skills = super::skill_select::RolledSkillStats::default();
            if super::socket::restore_runeword_with(&data.tables, item, ladder, |list| skills.observe(list)) {
                if let Some(record) = restored.iter_mut().find(|r| r.guid == item.guid) {
                    record.rolled_skills = skills;
                }
                activated.push(item.clone());
            }
        }
        for item in activated {
            self.refresh_item_and_fillers_replenish(&item, self.current_frame);
        }
    }

    /// Whether the items the last [`Self::restore_carried`] of `records` left on `client` are
    /// the saved records they came from, as the item area writes them back. `saved_list` is the
    /// list's saved bytes (`JM`, count, records). An item whose socket records all went into it
    /// compares byte for byte with its records; an item that kept only some of them compares as
    /// decoded, with its used-socket count set to the records it holds.
    pub(crate) fn restored_items_match(&mut self, client: usize, restored: &[RestoredRecord], records: &[SavedItem], saved_list: &[u8]) -> bool {
        self.check_restored_items(client, restored, records, saved_list, RestoreCheck::Settled)
    }

    fn check_restored_items(&mut self, client: usize, restored: &[RestoredRecord], records: &[SavedItem], saved_list: &[u8], check: RestoreCheck) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let stream = record_stream(records);
        let saved = if let Some(tables) = data.item_save.as_ref() {
            let Some(spans) = record_spans(saved_list, list_count(&stream), tables) else { return false };
            if spans.len() < stream.len() {
                return false;
            }
            Some((tables, spans))
        } else {
            None
        };
        let inventory = self.inventory(client);
        let (mut items, primary) = (inventory.items.clone(), inventory.primary_weapon);
        // Compare the state that finish_item_updates will leave, keeping the live
        // flags intact for the initial inventory messages.
        if !matches!(check, RestoreCheck::Settled) {
            for &(guid, _) in &inventory.updates {
                if let Some(item) = items.iter_mut().find(|i| i.guid == guid) {
                    item.flags &= !super::pickup::END_OF_UPDATE_CLEARED_FLAGS;
                }
            }
        }
        // A first save can still contain NEW on any root or filler. Loading intentionally
        // clears it, so restore just that bit on the comparison copies, never the live units.
        for item in &mut items {
            let Some(source) = restored.iter().find(|r| r.guid == item.guid) else { return false };
            let record = stream[source.record];
            // Equipment is placed by slot, even when the save has stale grid coordinates.
            // Verify that placement before reconstructing the input on the comparison copy.
            if record.mode == d2_items::item_codec::MODE_EQUIP {
                if item.mode != mode::EQUIPMENT
                    || item.page != generate::PAGE_NONE
                    || u32::from(item.body_loc) != record.body_loc
                    || item.pos != (i32::from(item.body_loc), 0)
                {
                    return false;
                }
                item.pos = (record.x as i32, record.y as i32);
                // Player slot placement clears DISABLED. Verify the input bit on the
                // copy before checking the live gear against the restored attributes.
                if matches!(check, RestoreCheck::PendingEquipment) {
                    item.flags |= record.flags & flag::DISABLED;
                }
            }
            item.flags |= record.flags & LOADED_CLEARED_FLAGS;
            // Validate the live socket cells before restoring the original
            // coordinates on the comparison copy, as for equipped roots.
            for (slot, (filler, &child)) in item.socketed.iter_mut().zip(&source.socketed).enumerate() {
                if filler.pos != (slot as i32, 0) {
                    return false;
                }
                let saved_child = stream[child];
                filler.pos = (saved_child.x as i32, saved_child.y as i32);
                filler.flags |= saved_child.flags & LOADED_CLEARED_FLAGS;
            }
            let Some((save_tables, ref spans)) = saved else { continue };
            let Some(actual) = serialize::serialize_item_save(&data.tables, item) else { return false };
            if used_sockets(record) == source.socketed.len() {
                let mut expected = saved_list[spans[source.record].clone()].to_vec();
                for &child in &source.socketed {
                    expected.extend_from_slice(&saved_list[spans[child].clone()]);
                }
                if actual != expected {
                    return false;
                }
            } else {
                let expected = with_used_sockets(record, source.socketed.iter().map(|&c| with_used_sockets(stream[c], Vec::new())).collect());
                if !d2_items::item_codec::read_item(&actual, &mut 0, save_tables).is_ok_and(|decoded| decoded == expected) {
                    return false;
                }
            }
        }
        saved.is_some() || self.item_list(&items, primary) == saved_list
    }

    /// Remove a runeword that no longer resolves after loading its fillers. A cursor item is
    /// destroyed with 0x42.
    fn drop_unresolved_runeword(&mut self, client: usize, guid: u32) {
        const REMOVE_FLAGS: u32 = 0x20;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let Some(index) = inventory.position(guid) else { return };
        let item = &inventory.items[index];
        if !super::runeword::unresolved_saved_runeword(tables, item) {
            return;
        }
        let (item_mode, loc, player) = (item.mode, item.body_loc, inventory.player_guid);
        match item_mode {
            mode::CONTAINER => {
                let packet = serialize::item_unit_packet(tables, &inventory.items[index], action::REMOVE_FROM_CONTAINER, REMOVE_FLAGS, (UNIT_PLAYER, player));
                let removed = inventory.items.remove(index);
                inventory.updates.retain(|&(g, _)| g != guid);
                inventory.refresh = true;
                match packet {
                    Some(packet) => inventory.direct.push(packet),
                    None => self.unported.push((guid, "item serialization (0x9D remove from container)")),
                }
                self.cancel_item_replenish(&removed);
            }
            mode::EQUIPMENT => {
                self.take_item_from_body_loc(client, loc, true);
            }
            mode::CURSOR => {
                inventory.updates.retain(|&(g, _)| g != guid);
                self.clear_cursor_and_delete_item(client, player);
            }
            _ => {}
        }
    }

    /// Starter items retain the new flag that restored records lose.
    pub(crate) fn keep_created_flags(&mut self, client: usize) {
        for item in &mut self.inventory(client).items {
            item.flags |= flag::NEW;
        }
    }

    /// Restore the Iron Golem item without a room and return its ID, or `None` if invalid.
    pub(crate) fn restore_golem_item(&mut self, record: &SavedItem, pos: (i32, i32), classic_ladder: Option<bool>) -> Option<u32> {
        let mut item = self.create_from_save(record)?;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let gem_apply_type = tables.item(item.class_id).map_or(0, |r| r.gem_apply_type());
        for child in &record.socketed {
            let Some(mut filler) = self.create_from_save(child) else { return None };
            filler.place_in_socket(item.socketed.len());
            super::affix::apply_gem_stats(tables, &mut filler, gem_apply_type);
            item.socketed.push(filler);
            item.flags |= flag::RELOAD;
        }
        // Discard a runeword whose recipe no longer matches.
        if super::runeword::unresolved_saved_runeword(tables, &item) {
            return None;
        }
        if let Some(ladder) = classic_ladder {
            super::socket::restore_runeword(tables, &mut item, ladder);
        }
        self.refresh_item_and_fillers_replenish(&item, self.current_frame);
        item.mode = mode::GROUND;
        item.page = generate::PAGE_NONE;
        item.body_loc = 0;
        item.pos = pos;
        let guid = item.guid;
        self.items.push(super::ground::GroundItem::new(item, None));
        Some(guid)
    }

    /// Create a fresh item from a record, leaving placement to the caller.
    pub(super) fn create_from_save(&mut self, record: &SavedItem) -> Option<Item> {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let code = u32::from_le_bytes(record.code);
        let Some(class_id) = tables.class_from_code(code) else {
            self.unported.push((0, "PlayerSaveCreateItemFromSaveData unknown base"));
            return None;
        };
        let row = tables.item(class_id).expect("resolved base");
        // Draw unit and modifier seeds from the game stream.
        let (guid, seed, item_seed) = self.create_item_unit();
        let mut item = Item {
            guid,
            class_id,
            code: row.code(),
            item_type: row.item_type(),
            quality: super::drop::quality::NORMAL,
            file_index: 0,
            item_level: 1,
            version: record.format as u16,
            flags: record.flags & !LOADED_CLEARED_FLAGS,
            mode: record.mode as u8,
            page: generate::PAGE_NONE,
            previous_page: 0,
            body_loc: 0,
            pos: (record.x as i32, record.y as i32),
            init_seed: seed.low(),
            mod_seed: item_seed.low(),
            seed,
            item_seed,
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
        if let Some(ear) = &record.ear {
            // Store the victim class as the file index alongside level and name.
            item.file_index = ear.class as i32;
            item.named.ear_level = ear.level as u8;
            item.named.name = ear.name.clone();
        }
        if let Some(name) = &record.name {
            item.named.name = name.clone();
        }
        if let Some([first, second, _]) = record.realm {
            // Keep the first two realm words and discard the third.
            item.named.realm = (first, second);
        }
        if let Some((_, gold)) = record.gold {
            item.set(stat::GOLD, gold as i32);
        }
        // Town Portal scrolls use book row 0 and Identify scrolls row 1.
        if tables.is_a(class_id, item_type::SCROLL) {
            match &record.code {
                b"tsc " => item.suffixes[0] = 0,
                b"isc " => item.suffixes[0] = 1,
                _ => {}
            }
        }
        if let Some(diff) = record.quest_diff {
            let save = tables.stat_save.get(stat::QUESTITEMDIFFICULTY as usize)?;
            item.set(stat::QUESTITEMDIFFICULTY, (diff as i32) << (save.val_shift & 31));
        }
        if let Some(ext) = &record.ext {
            restore_extended(tables, &mut item, ext);
        }
        Some(item)
    }
}

/// One item a player-list load left on the player: its unit, its record and the socket records
/// that went into it, as indices of the list's record stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestoredRecord {
    pub(crate) guid: u32,
    pub(crate) record: usize,
    pub(crate) socketed: Vec<usize>,
    /// Equipment callbacks run after validation but precede later records' owner messages.
    pub(crate) direct_end: usize,
    /// Only present during the join that first activates a socket recipe.
    pub(crate) rolled_skills: super::skill_select::RolledSkillStats,
}

impl RestoredRecord {
    fn new(guid: u32, record: usize, direct_end: usize) -> Self {
        Self { guid, record, socketed: Vec::new(), direct_end, rolled_skills: Default::default() }
    }
}

/// The records of a player list in stream order: each record, then the records saved after it.
pub(super) fn record_stream(records: &[SavedItem]) -> Vec<&SavedItem> {
    fn walk<'a>(record: &'a SavedItem, out: &mut Vec<&'a SavedItem>) {
        out.push(record);
        for child in &record.socketed {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    for record in records {
        walk(record, &mut out);
    }
    out
}

/// A record's used-socket count: the records the load reads after it as its children.
fn used_sockets(record: &SavedItem) -> usize {
    record.ext.as_ref().map_or(0, |ext| ext.n_socketed as usize)
}

/// The list's record count as the save writes it: the records of the stream that are no other
/// record's socket record, at any depth.
fn list_count(stream: &[&SavedItem]) -> usize {
    let (mut count, mut owed) = (0, 0);
    for record in stream {
        if owed == 0 {
            count += 1;
        } else {
            owed -= 1;
        }
        owed += used_sockets(record);
    }
    count
}

/// The byte range of each record of the saved list `list` (`JM`, `count`, records), in stream order.
fn record_spans(list: &[u8], count: usize, tables: &ItemSaveTables) -> Option<Vec<Range<usize>>> {
    let mut spans = Vec::new();
    let mut pos = 4;
    for _ in 0..count {
        d2_items::item_codec::visit_item_records(list, &mut pos, tables, |_, range, _| spans.push(range)).ok()?;
    }
    Some(spans)
}

/// `record` holding the socket records `socketed`, with its used-socket count set to match.
fn with_used_sockets(record: &SavedItem, socketed: Vec<SavedItem>) -> SavedItem {
    let mut item = SavedItem { socketed: Vec::new(), ..record.clone() };
    if let Some(ext) = &mut item.ext {
        ext.n_socketed = socketed.len() as u32;
    }
    item.socketed = socketed;
    item
}

/// Keep sending a displaced hand item's pending update after it leaves the inventory.
pub(crate) fn release_hand_item(inventory: &mut super::pickup::Inventory) -> Option<Item> {
    let at = inventory.hand_item()?;
    let item = inventory.items.remove(at);
    inventory.removed.push(item.clone());
    Some(item)
}

/// Decode the extended fields written by `crate::item::serialize`.
fn restore_extended(tables: &ItemTables, item: &mut Item, ext: &Extended) {
    let a = &tables.affix;
    // The 11-bit prefix and automagic fields drop their table offset.
    let prefix = |id: u32| if id == 0 { 0 } else { (id as usize + a.prefix_start) as u16 };
    item.init_seed = ext.seed;
    item.item_level = ext.ilvl as i32;
    item.quality = ext.quality.number() as i32;
    item.variant = ext.gfx.unwrap_or(0) as u8;
    item.auto_magic = ext.auto_affix.map_or(0, |id| (id as usize + a.automagic_start) as u16);
    match &ext.quality {
        Quality::Low(id) | Quality::Superior(id) => item.file_index = *id as i32,
        Quality::Normal(normal) => {
            if let Some((is_prefix, id)) = normal.charm {
                if is_prefix != 0 {
                    item.prefixes[0] = prefix(id);
                } else {
                    item.suffixes[0] = id as u16;
                }
            }
            if let Some(part) = normal.body_part {
                item.file_index = part as i32;
            }
            if let Some(scroll) = normal.scroll {
                item.suffixes[0] = scroll as u16;
            }
        }
        Quality::Magic { prefix: p, suffix } => {
            item.prefixes[0] = prefix(*p);
            item.suffixes[0] = *suffix as u16;
        }
        Quality::Set(id) | Quality::Unique(id) => item.file_index = if *id == 0xFFF { -1 } else { *id as i32 },
        Quality::Rare { name1, name2, affixes } | Quality::Crafted { name1, name2, affixes } => {
            item.rare_prefix = *name1 as u16;
            item.rare_suffix = *name2 as u16;
            for k in 0..3 {
                item.prefixes[k] = affixes[2 * k].map_or(0, prefix);
                item.suffixes[k] = affixes[2 * k + 1].map_or(0, |id| id as u16);
            }
        }
        Quality::Tempered { name1, name2 } => {
            item.rare_prefix = *name1 as u16;
            item.rare_suffix = *name2 as u16;
        }
        Quality::Other(_) => {}
    }
    if let Some(runeword) = ext.runeword {
        // Store the 16-bit runeword field in the first magic prefix.
        item.prefixes[0] = runeword as u16;
    }
    if let Some(defense) = ext.defense {
        item.set(stat::ARMORCLASS, defense as i32);
    }
    // Rebuild omitted armor and weapon stats from the base row, including ethereal scaling.
    if let Some(row) = tables.item(item.class_id) {
        if tables.is_a(item.class_id, item_type::ANY_ARMOR) {
            item.set(stat::TOBLOCK, i32::from(row.block()));
            item.set(stat::VELOCITYPERCENT, row.speed().wrapping_neg());
        } else if tables.is_a(item.class_id, item_type::WEAPON) {
            item.set(stat::ATTACKRATE, row.speed().wrapping_neg());
            let low = item.quality == super::drop::quality::LOW;
            let scale_min = |v: u8| -> i32 {
                if v == 0 {
                    0
                } else if low {
                    ((i32::from(v) * 3) >> 2).max(1)
                } else {
                    i32::from(v)
                }
            };
            let scale_max = |v: u8| -> i32 {
                if v == 0 {
                    0
                } else if low {
                    ((i32::from(v) * 3) >> 2).max(2)
                } else {
                    i32::from(v)
                }
            };
            let is_eth = item.flags & flag::ETHEREAL != 0;
            let eth = |v: i32| if is_eth { v * 3 / 2 } else { v };
            for (id, value) in [
                (stat::MINDAMAGE, eth(scale_min(row.min_dam()))),
                (stat::MAXDAMAGE, eth(scale_max(row.max_dam()))),
                (stat::SECONDARY_MINDAMAGE, eth(scale_min(row.min_dam2()))),
                (stat::SECONDARY_MAXDAMAGE, eth(scale_max(row.max_dam2()))),
            ] {
                if value != 0 {
                    item.set(id, value);
                }
            }
            if row.max_mis_dam() != 0 {
                item.set(stat::ITEM_THROW_MINDAMAGE, eth(scale_min(row.min_mis_dam())));
                item.set(stat::ITEM_THROW_MAXDAMAGE, eth(scale_max(row.max_mis_dam())));
            }
        }
    }
    if let Some(max) = ext.max_dur {
        item.set(stat::MAXDURABILITY, max as i32);
    }
    if let Some(current) = ext.cur_dur {
        item.set(stat::DURABILITY, current as i32);
    }
    if let Some((_, gold)) = ext.gold {
        item.set(stat::GOLD, gold as i32);
    }
    if let Some(quantity) = ext.quantity {
        item.set(stat::QUANTITY, quantity as i32);
    }
    if let Some(sockets) = ext.sockets {
        item.set(stat::ITEM_NUMSOCKETS, sockets as i32);
    }
    // Restore the item's own list (state 0, flags 0x40) before one inactive list per set bit.
    let mut lists = ext.lists.iter();
    if let Some(stats) = lists.next() {
        if !stats.is_empty() {
            item.mods.push(stat_list(tables, 0, 0x40, stats));
        }
    }
    for (k, &state) in SET_STATES.iter().enumerate() {
        if ext.set_mask.unwrap_or(0) & (1 << k) == 0 {
            continue;
        }
        if let Some(stats) = lists.next() {
            item.mods.push(stat_list(tables, state, 0x2040, stats));
        }
    }
    // Restore the runeword list last.
    if ext.runeword.is_some() {
        if let Some(stats) = lists.next() {
            item.mods.push(stat_list(tables, super::runeword::STATE_RUNEWORD, 0x40, stats));
        }
    }
}

/// Undo `ValShift` for saved values. Grouped partner stats are already unshifted.
fn stat_list(tables: &ItemTables, state: u16, flags: u32, stats: &[d2_items::item_codec::Stat]) -> ModList {
    let mut list = ModList { state, flags, stats: Vec::new() };
    let mut partner_of: &[u32] = &[];
    for s in stats {
        let partner = partner_of.contains(&s.id);
        let shift = if partner { 0 } else { tables.stat_save.get(s.id as usize).map_or(0, |c| u32::from(c.val_shift) & 31) };
        list.add(s.id, s.param, (s.value as i32).wrapping_shl(shift));
        if !partner {
            partner_of = grouped(s.id);
        }
    }
    list
}
