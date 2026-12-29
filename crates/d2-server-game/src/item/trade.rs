//! Manage player trade offers, mirrored items and inventory space. Back up carried items so
//! cancellation can restore them with new item IDs.

use super::cube::FLAG_MAGICAL;
use super::generate::{Item, PAGE_NONE, flag, mode, stat};
use super::ground::Loot;
use super::pickup::{
    InteractTarget, Inventory, PAGE_INVENTORY, Status, UPDATE_PUT_IN_CONTAINER, Update, find_grid_position, page_cells,
};
use super::serialize::action;
use super::tables::ItemTables;

/// Partner's offer grid.
pub(crate) const PAGE_TRADE_PARTNER: u8 = 1;
/// Player's own offer grid.
pub(crate) const PAGE_TRADE_OWN: u8 = 2;
/// Cube page.
const PAGE_CUBE: u8 = 3;
/// Monster unit type.
const FLAG_MONSTER: u32 = 0x1000;
/// Container removal (0x9D action 5) uses the previous page.
pub(crate) const UPDATE_TAKEN_FROM_CONTAINER: Update = Update::UnitEx(action::REMOVE_FROM_CONTAINER);
/// The box's item code (`'box '`).
const CODE_BOX: u32 = u32::from_le_bytes(*b"box ");
/// Inventory full message (0x5A, color 1, type 0x0E, argument 0).
const EVENT_INVENTORY_FULL: u8 = 0x0E;
/// Event 10 for a cube that still has contents.
const EVENT_CUBE_NOT_EMPTY: u8 = 10;

/// Trade conditions supplied by the world before each item operation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct TradeGate {
    /// Client of the other player in the interaction.
    pub(crate) partner: Option<usize>,
    /// Whether the partner has a backup inventory.
    pub(crate) partner_copy: bool,
    /// Whether classic progression is complete.
    pub(crate) classic_completed: bool,
    /// Trade restriction bit 0x800000 on either participant.
    pub(crate) settling: bool,
    /// Player's trade state.
    pub(crate) state: u32,
    /// Game difficulty used for quest items.
    pub(crate) difficulty: u8,
}

/// The trade state calls an item operation made; the live world runs them after it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TradeRequest {
    /// Set flag 0x400000, move both players to state 7 and send event 13 to both. Send 0x77 6 to
    /// the player before the partner.
    Initiate,
    /// Direct pickup replies follow permission and precede any mirrored withdrawal.
    PickupReplies(Vec<Vec<u8>>),
    /// Mirror an offer after placing it on trade grid 2.
    Add(u32),
    /// Remove the mirrored offer when taking an item from trade grid 2.
    Transfer(u32),
}

/// The trade copy's item parts of one player and the requests of the running item operation.
#[derive(Clone, Debug, Default)]
pub(crate) struct TradeItems {
    pub(crate) gate: TradeGate,
    pub(crate) requests: Vec<TradeRequest>,
    /// Classic trades use the save stream. Native trades keep the full unit trees.
    backup: Option<Vec<u8>>,
    pub(crate) native_backup: Option<Vec<Item>>,
    /// Refuse a save if an item could not return to its original location.
    pub(crate) native_restore_failed: bool,
    /// Own and mirrored item IDs, newest first.
    pairs: Vec<(u32, u32)>,
}

/// Read the base item code.
fn item_code(tables: &ItemTables, item: &Item) -> u32 {
    tables.item(item.class_id).map_or(item.code, |row| row.code())
}

/// Collect the item's ID and the IDs of its socketed fillers.
fn collect_item_guids(item: &Item, out: &mut Vec<u32>) {
    out.push(item.guid);
    for filler in &item.socketed {
        out.push(filler.guid);
    }
}

/// Trade event or inventory full notification (0x5A).
fn event_packet(event_type: u8, color: u8) -> Vec<u8> {
    let mut p = vec![0x5A, event_type, color];
    p.extend_from_slice(&[0; 4]);
    p.push(0);
    p.extend_from_slice(&[0; 32]);
    p
}

/// Whether a carried or cursor item satisfies the quest difficulty check.
/// Cursor items always compare against game difficulty; carried items check it
/// only when `bQuestDiffCheck` is set.
pub(crate) fn quest_item_eligible(tables: &ItemTables, item: &Item, difficulty: u8) -> bool {
    let Some(row) = tables.item(item.class_id) else { return true };
    !row.quest()
        || (item.mode != mode::CURSOR && !row.quest_diff_check())
        || i32::from(difficulty) <= super::stack::current(item, stat::QUESTITEMDIFFICULTY)
}

/// Quest lookups check the cursor first, then carried items except the partner's offer.
/// On the cursor every quest item checks difficulty, even when its carried copy would not.
pub(crate) fn quest_item_candidates<'a>(
    tables: &'a ItemTables,
    inventory: &'a Inventory,
    difficulty: u8,
) -> impl Iterator<Item = (usize, &'a Item)> {
    let hand = inventory.hand_item().map(|i| (i, &inventory.items[i]));
    let carried = inventory.items.iter().enumerate().filter(|(_, item)| item.mode != mode::CURSOR && item.page != PAGE_TRADE_PARTNER);
    hand.into_iter().chain(carried).filter(move |(_, item)| quest_item_eligible(tables, item, difficulty))
}

pub(crate) fn quest_item_index(tables: &ItemTables, inventory: &Inventory, code: u32, difficulty: u8) -> Option<usize> {
    quest_item_candidates(tables, inventory, difficulty).find_map(|(i, item)| (item_code(tables, item) == code).then_some(i))
}

impl Loot {
    /// Validate a player interaction and queue [`TradeRequest::Initiate`]. Without an interaction,
    /// allow trade states through 4.
    pub(crate) fn validate_and_initiate_trade(&mut self, client: usize, guid: u32, interacting: bool) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let gate = self.inventory(client).trade.gate;
        let Some(partner) = gate.partner.filter(|_| interacting) else {
            return gate.state <= 4;
        };
        if !gate.partner_copy || gate.classic_completed || gate.settling {
            return false;
        }
        let mut allowed = gate.state != 4;
        let item = self.inventory(client).items.iter().find(|i| i.guid == guid).cloned();
        if let Some(item) = item {
            let row = tables.item(item.class_id);
            if row.is_some_and(|row| row.quest()) {
                let code = item_code(tables, &item);
                let inventory = self.inventory(client);
                if code == CODE_BOX && inventory.items.iter().any(|i| i.mode == mode::CONTAINER && i.page == PAGE_CUBE) {
                    allowed = false;
                    inventory.direct.push(event_packet(EVENT_CUBE_NOT_EMPTY, 0));
                }
                if quest_item_index(tables, self.inventory(partner), code, gate.difficulty).is_some() {
                    allowed = false;
                }
            } else if item.flags & FLAG_MONSTER != 0 {
                allowed = false;
            }
        }
        self.inventory(client).trade.requests.push(TradeRequest::Initiate);
        allowed
    }

    /// Move a stored item to the cursor (0x19). Reject missing or unowned items as bad targets and
    /// flagged refusals as bad parameters.
    pub(crate) fn pick_up_to_cursor(&mut self, client: usize, packet: &[u8], permission: impl FnOnce(&mut Self, u32) -> bool) -> Status {
        if packet.len() != 5 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[1..5].try_into().expect("5-byte 0x19"));
        let inventory = self.inventory(client);
        let Some(item) = inventory.items.iter().find(|i| i.guid == guid) else { return Status::BadTarget };
        if item.mode != mode::CONTAINER {
            return Status::BadTarget;
        }
        let page = item.page;
        if inventory.hand_item().is_some() {
            inventory.direct.push(event_packet(EVENT_INVENTORY_FULL, 1));
            return Status::BadData;
        }
        if page == PAGE_TRADE_PARTNER {
            return Status::BadParams;
        }
        if permission(self, guid) {
            let busy = !matches!(self.inventory(client).interact_target, InteractTarget::None | InteractTarget::Missing);
            if let Err(true) = self.take_item_to_cursor(client, guid, busy, false, false) {
                return Status::BadParams;
            }
        }
        Status::Ok
    }

    /// Without an interaction only the inventory page permits removal. Taking an item from page 2
    /// also removes the partner's clone. Return the result flag on refusal.
    pub(crate) fn take_item_to_cursor(&mut self, client: usize, guid: u32, busy: bool, removed: bool, ignore_hand: bool) -> Result<(), bool> {
        let data = std::sync::Arc::clone(&self.data);
        let inventory = self.inventory(client);
        if inventory.hand_item().is_some() && !ignore_hand {
            return Err(false);
        }
        let Some(index) = inventory.items.iter().position(|i| i.guid == guid) else { return Err(true) };
        let page = inventory.items[index].page;
        if !busy && page != PAGE_INVENTORY {
            return Err(true);
        }
        if inventory.items[index].mode != mode::CONTAINER {
            return Err(true);
        }
        let before = inventory.direct.len();
        inventory.send_stackable_usage_packets();
        let mut item = inventory.items.remove(index);
        let mut unported = Vec::new();
        inventory.update_item_skill(&data.tables, &data.skill_rules, inventory.player_guid, false, &item, &mut unported);
        if inventory.direct.len() > before && matches!(inventory.trade.requests.last(), Some(TradeRequest::Initiate)) {
            inventory.trade.requests.push(TradeRequest::PickupReplies(inventory.direct.split_off(before)));
        }
        // Stat synchronization accounts for removed equipment and charms.
        item.previous_page = page;
        item.page = PAGE_NONE;
        item.mode = mode::CURSOR;
        if removed {
            item.flags |= flag::REMOVED;
        }
        if page == PAGE_TRADE_OWN {
            inventory.trade.requests.push(TradeRequest::Transfer(guid));
        }
        if !item.socketed.is_empty() {
            item.flags |= flag::RELOAD;
        }
        item.flags &= !flag::DISABLED;
        let mut removed_guids = Vec::new();
        if page == PAGE_TRADE_PARTNER {
            // The partner's clone never reaches the cursor. Remove it during this frame's update.
            collect_item_guids(&item, &mut removed_guids);
            inventory.removed.push(item);
        } else {
            inventory.items.push(item);
        }
        inventory.upsert(guid, UPDATE_TAKEN_FROM_CONTAINER);
        inventory.refresh = true;
        self.unported.extend(unported);
        for removed_guid in removed_guids {
            self.replenish_timers.remove(&removed_guid);
        }
        Ok(())
    }

    /// Save carried items for trade rollback.
    pub(crate) fn backup_trade_items(&mut self, client: usize) {
        let inventory = self.inventory(client);
        if inventory.native {
            inventory.trade.native_backup = Some(super::native::ordered(&inventory.items, inventory.primary_weapon));
            return;
        }
        let buffer = self.carried_item_list(client);
        self.inventory(client).trade.backup = Some(buffer);
    }

    /// Release the inventory backup.
    pub(crate) fn free_trade_items(&mut self, client: usize) {
        let inventory = self.inventory(client);
        inventory.trade.backup = None;
        inventory.trade.native_backup = None;
        inventory.trade.pairs.clear();
    }

    /// Reset stored book and scroll charges, silently delete carried and cursor items and reload
    /// the backup with new IDs. Reapply item skills in placement order. Trade state
    /// handles gold separately. Return the native root ID changes for skill bindings.
    pub(crate) fn restore_trade_items(&mut self, client: usize, owner: u32) -> Vec<(u32, u32)> {
        let Some(mut items) = self.inventory(client).trade.native_backup.take() else {
            self.restore_classic_trade_items(client, owner);
            return Vec::new();
        };
        self.clear_trade_inventory(client, owner);
        let mut owners = Vec::with_capacity(items.len());
        for item in &mut items {
            let restored = self.clone_item(item);
            let guid = restored.guid;
            let fillers = restored.socketed.clone();
            if self.restore_root(client, restored, Some(owner)) {
                for filler in &fillers {
                    self.refresh_item_replenish(filler, self.current_frame);
                }
                owners.push((item.guid, guid));
                // A failed exchange can keep the trade open. Checkpoints and the
                // next rollback must refer to the current owners of these roots.
                item.guid = guid;
            } else {
                self.inventory(client).trade.native_restore_failed = true;
                self.unported.push((item.guid, "native trade rollback placement"));
            }
        }
        self.inventory(client).trade.native_backup = Some(items);
        owners
    }

    fn restore_classic_trade_items(&mut self, client: usize, owner: u32) {
        let Some(buffer) = self.inventory(client).trade.backup.clone() else { return };
        let data = std::sync::Arc::clone(&self.data);
        let Some(save_tables) = data.item_save.as_ref() else {
            self.unported.push((0, "TradeRestoreInventoryFromBackup without the save-form item tables"));
            return;
        };
        let Ok(records) = d2_save::item_save::read_item_list(&buffer, &mut 0, save_tables) else {
            self.unported.push((0, "TradeRestoreInventoryFromBackup unreadable save stream"));
            return;
        };
        self.clear_trade_inventory(client, owner);
        let inventory = self.inventory(client);
        let (gold, gold_synced) = (inventory.gold, inventory.gold_synced);
        self.restore_loaded(client, &records, gold, owner);
        self.inventory(client).gold_synced = gold_synced;
    }

    fn clear_trade_inventory(&mut self, client: usize, owner: u32) {
        let data = std::sync::Arc::clone(&self.data);
        let mut removed_guids = Vec::new();
        {
            let inventory = self.inventory(client);
            let items = std::mem::take(&mut inventory.items);
            for item in &items {
                if item.mode == mode::CONTAINER {
                    inventory.reset_book_scroll_skill_quantity(&data.tables, owner, item);
                }
                collect_item_guids(item, &mut removed_guids);
            }
            inventory.primary_weapon = None;
            inventory.weapon_guid = None;
        }
        for guid in removed_guids {
            self.replenish_timers.remove(&guid);
        }
    }

    /// Trade and class inventory grid records.
    fn grid(&self, client: usize, page: u8) -> Option<(u8, u8)> {
        let inventory = self.inventories.iter().find(|inv| inv.client == client)?;
        inventory.page_grid(&self.data.tables, inventory.class_id?, page)
    }

    /// Clone the offered item into the matching cell of the partner's grid 1. Delete the clone and
    /// return `None` if it does not fit.
    pub(crate) fn add_trade_clone(&mut self, client: usize, partner: usize, guid: u32) -> Option<u32> {
        let owner = self.inventory(client);
        let index = owner.position(guid)?;
        let item = owner.items[index].clone();
        // The mirror uses the pre-clone flags. The owner's pending placement sees
        // the marker, which survives withdrawal. Native transfers retain their save flags.
        if !owner.native {
            owner.items[index].flags |= FLAG_MAGICAL;
        }
        let mut clone = self.clone_item(&item);
        clone.mode = mode::CURSOR;
        clone.page = PAGE_TRADE_PARTNER;
        let grid = self.grid(partner, PAGE_TRADE_PARTNER)?;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let at = (item.pos.0.max(0), item.pos.1.max(0));
        let inventory = self.inventory(partner);
        if !inventory.grid_fits(tables, grid, &clone, at) {
            return None;
        }
        clone.pos = at;
        clone.mode = mode::CONTAINER;
        clone.body_loc = 0;
        if !clone.socketed.is_empty() {
            // Socket fillers are already part of the clone.
            clone.flags |= flag::RELOAD;
        }
        clone.flags &= !flag::DISABLED;
        let clone_guid = clone.guid;
        let placed = clone.clone();
        // A displayed offer is a stored item in the partner's inventory until withdrawn.
        let mut unported = Vec::new();
        inventory.update_item_skill(tables, &data.skill_rules, inventory.player_guid, true, &clone, &mut unported);
        inventory.items.push(clone);
        inventory.upsert(clone_guid, UPDATE_PUT_IN_CONTAINER);
        self.unported.extend(unported);
        self.refresh_item_replenish(&placed, self.current_frame);
        for filler in &placed.socketed {
            self.refresh_item_replenish(filler, self.current_frame);
        }
        self.inventory(client).trade.pairs.insert(0, (guid, clone_guid));
        Some(clone_guid)
    }

    /// Remove the mapped clone without affecting the partner's cursor.
    pub(crate) fn take_trade_clone(&mut self, client: usize, partner: usize, guid: u32) {
        let pair = self.inventory(client).trade.pairs.iter().find(|&&(own, _)| own == guid).copied();
        if let Some((_, clone)) = pair {
            let _ = self.take_item_to_cursor(partner, clone, true, true, true);
        }
    }

    /// Reserve both offers in copies of the receiving grids. An error of false means the first
    /// offer did not fit, true means the second.
    pub(crate) fn can_items_be_traded(&mut self, a: usize, b: usize) -> Result<(), bool> {
        for (owner, receiver, fit) in [(a, b, false), (b, a, true)] {
            let data = std::sync::Arc::clone(&self.data);
            let tables = &data.tables;
            let Some((w, h)) = self.grid(receiver, PAGE_INVENTORY).map(|(w, h)| (usize::from(w), usize::from(h))) else {
                return Err(fit);
            };
            let mut cells = page_cells(tables, self.inventory(receiver), PAGE_INVENTORY, w, h);
            let offer: Vec<Item> = self.inventory(owner).items.iter().filter(|i| i.mode == mode::CONTAINER && i.page == PAGE_TRADE_OWN).cloned().collect();
            for item in offer {
                let Some(row) = tables.item(item.class_id) else { return Err(fit) };
                let (iw, ih) = (usize::from(row.inv_width()), usize::from(row.inv_height()));
                let Some((x, y)) = find_grid_position(&cells, w, h, iw, ih) else { return Err(fit) };
                for yy in y..y + ih {
                    for xx in x..x + iw {
                        cells[yy * w + xx] = true;
                    }
                }
            }
        }
        Ok(())
    }

    /// Check pickup eligibility for every item offered by the owner.
    pub(crate) fn offer_pickable(&mut self, owner: usize, pickable: impl Fn(&Item) -> bool) -> bool {
        self.inventory(owner).items.iter().filter(|i| i.mode == mode::CONTAINER && i.page == PAGE_TRADE_OWN).all(pickable)
    }

    /// Clone each offered item into the recipient's grid and clear the recipient's hand. Fail if
    /// placement runs out of space. Reset outgoing book and scroll skills before removing both
    /// trade grids with direct 0x9D action 5 messages.
    pub(crate) fn move_trade_offer(&mut self, src: usize, dst: usize, player_guid: u32, receiver_guid: u32) -> bool {
        let native = self.inventory(src).native;
        if native != self.inventory(dst).native {
            return false;
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let offer: Vec<Item> = self.inventory(src).items.iter().filter(|i| i.mode == mode::CONTAINER && i.page == PAGE_TRADE_OWN).cloned().collect();
        for original in offer {
            let mut clone = self.clone_item(&original);
            self.inventory(dst).send_stackable_usage_packets();
            let Some((w, h)) = self.grid(dst, PAGE_INVENTORY).map(|(w, h)| (usize::from(w), usize::from(h))) else { return false };
            let Some(row) = tables.item(clone.class_id) else { return false };
            let inventory = self.inventory(dst);
            let cells = page_cells(tables, inventory, PAGE_INVENTORY, w, h);
            let Some((x, y)) = find_grid_position(&cells, w, h, usize::from(row.inv_width()), usize::from(row.inv_height())) else { return false };
            clone.pos = (x as i32, y as i32);
            clone.mode = mode::CONTAINER;
            clone.page = PAGE_INVENTORY;
            clone.body_loc = 0;
            if !clone.socketed.is_empty() {
                clone.flags |= flag::RELOAD;
            }
            clone.flags &= !flag::DISABLED;
            let guid = clone.guid;
            let placed = clone.clone();
            // Placement grants charges immediately. After both offers move, the trade resets
            // and rebuilds quantities from the two final inventories.
            let mut unported = Vec::new();
            inventory.update_item_skill(tables, &data.skill_rules, receiver_guid, true, &clone, &mut unported);
            inventory.items.push(clone);
            inventory.upsert(guid, UPDATE_PUT_IN_CONTAINER);
            let displaced = super::save::release_hand_item(inventory);
            self.unported.extend(unported);
            if let Some(displaced) = displaced {
                self.cancel_item_replenish(&displaced);
            }
            // Arm durability and quantity replenishment on the received clone and any socketed fillers.
            self.refresh_item_and_fillers_replenish(&placed, self.current_frame);
        }
        let mut removed_guids = Vec::new();
        {
            let inventory = self.inventory(src);
            let mut kept = Vec::new();
            let mut unported = Vec::new();
            for item in std::mem::take(&mut inventory.items) {
                if item.mode != mode::CONTAINER || !matches!(item.page, PAGE_TRADE_PARTNER | PAGE_TRADE_OWN) {
                    kept.push(item);
                    continue;
                }
                if item.page == PAGE_TRADE_OWN {
                    inventory.reset_book_scroll_skill_quantity(tables, player_guid, &item);
                }
                // Notify the sender of container removal.
                match super::serialize::item_unit_packet(tables, &item, action::REMOVE_FROM_CONTAINER, flag::REMOVED, (super::pickup::UNIT_PLAYER, player_guid)) {
                    Some(p) => inventory.direct.push(p),
                    None => unported.push((item.guid, "item serialization (affix stat lists)")),
                }
                collect_item_guids(&item, &mut removed_guids);
            }
            inventory.items = kept;
            inventory.refresh = true;
            self.unported.extend(unported);
        }
        for guid in removed_guids {
            self.replenish_timers.remove(&guid);
        }
        true
    }

    /// Add gold up to 10,000 per level and return the amounts dropped in nearby overflow piles.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn give_gold_or_drop(
        &mut self,
        map: &mut crate::path::CollisionMap,
        client: usize,
        level: i32,
        amount: i32,
        pos: (i32, i32),
        room: Option<u32>,
        expansion: bool,
    ) -> Vec<i32> {
        let limit = (level as u32).wrapping_mul(10_000);
        let current = self.inventory(client).gold as u32;
        let amount_u = amount as u32;
        if current == limit {
            return match room {
                Some(room) if amount_u > 0 => self.spawn_gold_piles(map, pos, room, expansion, amount),
                _ => Vec::new(),
            };
        }
        if current.wrapping_add(amount_u) > limit {
            let add = limit.wrapping_sub(current) as i32;
            let next = (current as i32).wrapping_add(add);
            self.inventory(client).gold = if next < 0 || (next as u32) > limit { 0 } else { next };
            let overflow = current.wrapping_sub(limit).wrapping_add(amount_u);
            return match room {
                Some(room) if overflow > 0 => self.spawn_gold_piles(map, pos, room, expansion, overflow as i32),
                _ => Vec::new(),
            };
        }
        let next = (current as i32).wrapping_add(amount);
        self.inventory(client).gold = if next < 0 || (next as u32) > limit { 0 } else { next };
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::ground::LootData;

    #[test]
    fn quest_lookup_prefers_the_cursor_and_checks_difficulty_by_location() {
        use crate::item::item_save_replenish_tests::make_item;
        use crate::item::tables::{ITEMS_STRIDE, ItemRow};

        let code = u32::from_le_bytes(*b"qey ");
        let mut row = vec![0; ITEMS_STRIDE];
        row[0x80..0x84].copy_from_slice(&code.to_le_bytes());
        row[0x12A] = 1; // Quest item.
        row[0x12B] = 1; // Check carried difficulty.
        let mut tables = ItemTables::synthetic(vec![ItemRow(row)], vec![], vec![]);
        let mut inv = Inventory::default();
        for (page, difficulty) in [(PAGE_TRADE_PARTNER, 2), (PAGE_INVENTORY, 0), (PAGE_TRADE_OWN, 1), (PAGE_INVENTORY, 2)] {
            let mut item = make_item(&tables, inv.items.len() as u32 + 1, b"qey ", mode::CONTAINER, page, 0);
            item.set(stat::QUESTITEMDIFFICULTY, difficulty);
            inv.items.push(item);
        }
        let mut hand = make_item(&tables, 5, b"qey ", mode::CURSOR, PAGE_NONE, 0);
        hand.set(stat::QUESTITEMDIFFICULTY, 1);
        inv.items.push(hand);
        assert_eq!(quest_item_index(&tables, &inv, code, 1), Some(4));
        assert_eq!(quest_item_index(&tables, &inv, code, 2), Some(3));
        inv.items[4].set(stat::QUESTITEMDIFFICULTY, 0);
        assert_eq!(quest_item_index(&tables, &inv, code, 1), Some(2));
        inv.items.remove(3);
        assert_eq!(quest_item_index(&tables, &inv, code, 2), None);
        tables.items[0].0[0x12B] = 0;
        assert_eq!(quest_item_index(&tables, &inv, code, 2), Some(1));
    }

    /// Check gold transfers below and above the level-based carry limit.
    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_give_gold_or_drop_spawns_overflow_piles() {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open archives");
        let data = std::sync::Arc::new(LootData::load(&mut archives).expect("load loot data"));
        let mut loot = Loot::new(data, 9);
        let mut map = crate::item::drop_spot::open_area(1, (80, 80), 50);

        // 1. Below limit (level 1 -> limit 10_000): no pile dropped.
        loot.inventory(0).gold = 4_000;
        let piles = loot.give_gold_or_drop(&mut map, 0, 1, 2_500, (100, 100), Some(1), true);
        assert!(piles.is_empty());
        assert_eq!(loot.inventory(0).gold, 6_500);
        assert!(loot.items.is_empty());

        // 2. Crossing limit (6_500 + 4_000 = 10_500 -> cap 10_000, drop 500).
        let piles = loot.give_gold_or_drop(&mut map, 0, 1, 4_000, (100, 100), Some(1), true);
        assert_eq!(piles, vec![500]);
        assert_eq!(loot.inventory(0).gold, 10_000);
        assert_eq!(loot.items.len(), 1);
        assert_eq!(loot.items[0].item.stat(stat::GOLD), 500);
        assert!(loot.items[0].refresh);
        // The offset cell (x + 2, y + 3) is free.
        assert_eq!(loot.items[0].item.pos, (102, 103));

        // 3. Already at limit (10_000 + 750 -> carried stays 10_000, drop 750).
        let piles = loot.give_gold_or_drop(&mut map, 0, 1, 750, (100, 100), Some(1), true);
        assert_eq!(piles, vec![750]);
        assert_eq!(loot.inventory(0).gold, 10_000);
        assert_eq!(loot.items.len(), 2);
        assert_eq!(loot.items[1].item.stat(stat::GOLD), 750);
        // The first pile blocks (102, 103). The left neighbor wins the distance-one tie.
        assert_eq!(loot.items[1].item.pos, (101, 103));
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_trade_completion_rearms_replenish_on_receiver_and_clears_sender_timers() {
        use crate::item::affix::ModList;
        use crate::item::generate::{GenContext, create_item_instance};
        use crate::item::replenish::{STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY};

        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open archives");
        let data = std::sync::Arc::new(LootData::load(&mut archives).expect("load loot data"));
        let mut loot = Loot::new(std::sync::Arc::clone(&data), 23);
        for (client, player_guid) in [(0, 10), (1, 20)] {
            let inv = loot.inventory(client);
            inv.class_id = Some(1);
            inv.expansion = true;
            inv.player_guid = player_guid;
        }

        let make = |loot: &mut Loot, code: &[u8; 4]| {
            let class_id = data.tables.class_from_code(u32::from_le_bytes(*code)).expect("item code");
            let ctx = GenContext {
                class_id,
                quality: 2,
                file_index: 0,
                flags: flag::IDENTIFIED,
                item_level: 20,
                pos: (0, 0),
                item_format: 0x65,
                expansion: true,
                difficulty: 0,
                closed_non_ladder: false,
                source_class: Some(1),
                source_is_player: true,
            };
            create_item_instance(&data.tables, loot, &ctx).expect("item")
        };

        let mut armor = make(&mut loot, b"qui ");
        armor.mode = mode::CONTAINER;
        armor.page = PAGE_TRADE_OWN;
        armor.pos = (0, 0);
        armor.set(stat::MAXDURABILITY, 15);
        armor.set(stat::DURABILITY, 5);
        let mut dur_mods = ModList { flags: 0x40, ..ModList::default() };
        dur_mods.add(STAT_REPLENISH_DURABILITY, 0, 10);
        armor.mods.push(dur_mods);
        let mut filler = make(&mut loot, b"gcv ");
        filler.place_in_socket(0);
        let old_filler_guid = filler.guid;
        armor.socketed.push(filler);
        let old_armor_guid = armor.guid;
        loot.refresh_item_replenish(&armor, 100);
        loot.replenish_timers.insert(old_filler_guid, 360);
        assert_eq!(loot.replenish_timers.get(&old_armor_guid), Some(&351));
        loot.inventory(0).items.push(armor);

        let mut jav = make(&mut loot, b"jav ");
        jav.mode = mode::CONTAINER;
        jav.page = PAGE_TRADE_OWN;
        jav.pos = (0, 0);
        jav.set(stat::QUANTITY, 10);
        let mut qty_mods = ModList { flags: 0x40, ..ModList::default() };
        qty_mods.add(STAT_REPLENISH_QUANTITY, 0, 10);
        jav.mods.push(qty_mods);
        let old_jav_guid = jav.guid;
        loot.refresh_item_replenish(&jav, 120);
        assert_eq!(loot.replenish_timers.get(&old_jav_guid), Some(&371));
        loot.inventory(1).items.push(jav);

        // Mirroring arms the partner's copy; withdrawing clears that mirror timer.
        loot.current_frame = 200;
        let withdrawn_mirror = loot.add_trade_clone(0, 1, old_armor_guid).expect("first mirror");
        assert_eq!(loot.replenish_timers.get(&withdrawn_mirror), Some(&451));
        loot.take_trade_clone(0, 1, old_armor_guid);
        assert!(!loot.replenish_timers.contains_key(&withdrawn_mirror));
        assert_eq!(loot.replenish_timers.get(&old_armor_guid), Some(&351));

        let armor_mirror = loot.add_trade_clone(0, 1, old_armor_guid).expect("armor mirror");
        let jav_mirror = loot.add_trade_clone(1, 0, old_jav_guid).expect("javelin mirror");
        assert_eq!(loot.replenish_timers.get(&armor_mirror), Some(&451));
        assert_eq!(loot.replenish_timers.get(&jav_mirror), Some(&451));

        // Completing the trade arms the new receiver GUIDs and clears sender and mirror timers.
        loot.current_frame = 300;
        assert!(loot.move_trade_offer(0, 1, 10, 20));
        assert!(loot.move_trade_offer(1, 0, 20, 10));

        for stale in [old_armor_guid, old_filler_guid, old_jav_guid, armor_mirror, jav_mirror] {
            assert!(!loot.replenish_timers.contains_key(&stale), "stale trade timer {stale} cleared");
        }
        let new_armor_guid = loot.inventory(1).items.iter().find(|i| i.code == u32::from_le_bytes(*b"qui ")).expect("received armor").guid;
        let new_jav_guid = loot.inventory(0).items.iter().find(|i| i.code == u32::from_le_bytes(*b"jav ")).expect("received javelin").guid;
        assert_ne!(new_armor_guid, old_armor_guid);
        assert_ne!(new_jav_guid, old_jav_guid);
        assert_eq!(loot.replenish_timers.get(&new_armor_guid), Some(&551));
        assert_eq!(loot.replenish_timers.get(&new_jav_guid), Some(&551));

        loot.inventory(0).direct.clear();
        loot.inventory(1).direct.clear();
        // Neither old nor mirror deadlines fire before the new clone deadlines.
        assert!(loot.tick_replenish(451).is_empty());
        assert_eq!(loot.inventory(1).items.iter().find(|i| i.guid == new_armor_guid).unwrap().stat(stat::DURABILITY), 5);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == new_jav_guid).unwrap().stat(stat::QUANTITY), 10);

        let ticks = loot.tick_replenish(551);
        assert_eq!(ticks.len(), 2);
        assert_eq!(loot.inventory(1).items.iter().find(|i| i.guid == new_armor_guid).unwrap().stat(stat::DURABILITY), 6);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == new_jav_guid).unwrap().stat(stat::QUANTITY), 11);
        assert_eq!(loot.replenish_timers.get(&new_armor_guid), Some(&802));
        assert_eq!(loot.replenish_timers.get(&new_jav_guid), Some(&802));
        assert!(loot.inventory(1).direct.iter().any(|p| p.first() == Some(&0x3E)));
        assert!(loot.inventory(0).direct.iter().any(|p| p.first() == Some(&0x3E)));
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn installed_trade_rollback_clears_old_timers_and_rearms_restored_items() {
        use crate::item::affix::ModList;
        use crate::item::generate::{GenContext, create_item_instance};
        use crate::item::replenish::STAT_REPLENISH_DURABILITY;

        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).expect("open archives");
        let data = std::sync::Arc::new(LootData::load(&mut archives).expect("load loot data"));
        let mut loot = Loot::new(std::sync::Arc::clone(&data), 29);
        for (client, player_guid) in [(0, 10), (1, 20)] {
            let inv = loot.inventory(client);
            inv.class_id = Some(1);
            inv.expansion = true;
            inv.native = true;
            inv.player_guid = player_guid;
        }
        let class_id = data.tables.class_from_code(u32::from_le_bytes(*b"qui ")).expect("qui");
        let ctx = GenContext {
            class_id,
            quality: 2,
            file_index: 0,
            flags: flag::IDENTIFIED,
            item_level: 20,
            pos: (0, 0),
            item_format: 0x65,
            expansion: true,
            difficulty: 0,
            closed_non_ladder: false,
            source_class: Some(1),
            source_is_player: true,
        };
        let mut armor = create_item_instance(&data.tables, &mut loot, &ctx).expect("armor");
        armor.mode = mode::CONTAINER;
        armor.page = PAGE_INVENTORY;
        armor.pos = (0, 0);
        armor.set(stat::MAXDURABILITY, 15);
        armor.set(stat::DURABILITY, 5);
        let mut dur_mods = ModList { flags: 0x40, ..ModList::default() };
        dur_mods.add(STAT_REPLENISH_DURABILITY, 0, 10);
        armor.mods.push(dur_mods);
        let old_guid = armor.guid;
        loot.refresh_item_replenish(&armor, 100);
        loot.inventory(0).items.push(armor);

        loot.backup_trade_items(0);
        loot.current_frame = 250;
        let replaced = loot.restore_trade_items(0, 10);
        assert_eq!(replaced.len(), 1);
        let new_guid = replaced[0].1;
        assert_ne!(new_guid, old_guid);
        assert!(!loot.replenish_timers.contains_key(&old_guid));
        assert_eq!(loot.replenish_timers.get(&new_guid), Some(&501));
    }
}
