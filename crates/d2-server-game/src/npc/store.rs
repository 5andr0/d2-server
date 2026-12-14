//! Track NPC stock, overflow, player interactions, individual gambling inventories and hireling
//! offers. Apply repair, resale and item service rules before changing an item.

use super::rolls::{HireSlot, QUALITY_LOW, QUALITY_MAGIC, QUALITY_NORMAL};
use super::{INIT_TABLE, NpcTables, Store, store_of};
use crate::item::affix::max_durability;
use crate::item::generate::{GenContext, Item, ItemUnits, create_item_instance, flag, mode, stat};
use crate::item::ground::Loot;
use crate::item::pickup::find_grid_position;
use crate::item::stack::{current, max_stack};
use crate::item::tables::ItemTables;

/// Purchased item flag.
pub(crate) const FLAG_BOUGHT: u32 = 0x2;
/// Broken item flag.
pub(crate) const FLAG_BROKEN: u32 = 0x100;
/// Monster item flag.
const FLAG_MONSTER: u32 = 0x1000;
/// First and second trade pages.
pub(crate) const PAGE_TRADE1: u8 = 1;
pub(crate) const PAGE_TRADE2: u8 = 2;
/// No storage page.
pub(crate) const PAGE_NONE: u8 = 0xFF;
/// ItemTypes `StorePage` (raw byte 0x22 of the record).
const ITEMTYPES_STOREPAGE: usize = 0x22;
/// NPC inventories use grid record 5 on every page.
pub(crate) const NPC_INVENTORY_RECORD: usize = 5;
/// Player body part type.
const TYPE_PLAYER_BODY_PART: i32 = 0x27;
/// Delay before restocking a store, in milliseconds.
pub(crate) const REFILL_MILLIS: u32 = 240_000;

/// A player's gamble offers and the removal updates that live until this inventory is discarded.
#[derive(Clone, Debug)]
pub(crate) struct GambleInventory {
    pub(crate) player: u32,
    pub(crate) items: Vec<Item>,
    pub(crate) removals: Vec<Item>,
}

/// Store and interaction state for one NPC.
#[derive(Clone, Debug, Default)]
pub(crate) struct GameNpc {
    pub(crate) class: i32,
    pub(crate) act: u8,
    /// Store configuration when the NPC trades.
    pub(crate) store: Option<Store>,
    /// NPC ID set by the trade interaction.
    pub(crate) guid: Option<u32>,
    /// Whether a trade is active.
    pub(crate) trading: bool,
    pub(crate) store_filled: bool,
    pub(crate) refill_pending: bool,
    pub(crate) hirelings_ready: bool,
    /// Most recent trade tick.
    pub(crate) last_tick: u32,
    /// The NPC unit's inventory: the store pages.
    pub(crate) items: Vec<Item>,
    /// Overflow items and trade requests, newest first.
    pub(crate) overflow: Vec<QueueEntry>,
    /// Player ID and gambling status for each interaction, newest first.
    pub(crate) interactions: Vec<(u32, bool)>,
    /// Separate gambling inventories for each player.
    pub(crate) proxies: Vec<GambleInventory>,
    /// Hireling slots populated during inventory initialization.
    pub(crate) hire: Vec<HireSlot>,
}

impl GameNpc {
    /// Create the player's interaction at the front of the list.
    pub(crate) fn interaction(&mut self, player: u32) -> &mut (u32, bool) {
        let at = match self.interactions.iter().position(|e| e.0 == player) {
            Some(at) => at,
            None => {
                self.interactions.insert(0, (player, false));
                0
            }
        };
        &mut self.interactions[at]
    }

    /// Find a player's gambling inventory.
    pub(crate) fn proxy(&self, player: u32) -> Option<&GambleInventory> {
        self.proxies.iter().find(|p| p.player == player)
    }

    pub(crate) fn proxy_mut(&mut self, player: u32) -> Option<&mut GambleInventory> {
        self.proxies.iter_mut().find(|p| p.player == player)
    }

    /// Clear gambling inventories, stock and overflow and mark the store empty.
    pub(crate) fn reset_proxy(&mut self) {
        if self.store.is_some_and(|s| s.gamble) {
            self.proxies.clear();
        }
        self.items.clear();
        self.overflow.clear();
        self.store_filled = false;
        self.last_tick = 0;
    }

    /// Remove the player's interaction and any gambling inventory.
    pub(crate) fn remove_player(&mut self, player: u32) {
        if self.store.is_some_and(|s| s.gamble) {
            self.proxies.retain(|p| p.player != player);
        }
        self.interactions.retain(|e| e.0 != player);
    }
}

/// A pending store placement or trade action.
#[allow(dead_code)] // Level gains enqueue trade actions. Gameplay does not drain the queue.
#[derive(Clone, Debug)]
pub(crate) enum QueueEntry {
    /// An item waiting for space in the store.
    Item(Item),
    /// Trade action with a unit ID or, for a level gain, the new level.
    Trade { unit: u32, param: u32, action: i32 },
}

/// Prepend a trade entry containing the new level, parameter 1 and action 4 to each stocked,
/// trading NPC's queue.
pub(crate) fn refresh_gamble_for_all_npcs(control: &mut NpcControl, level: u32) {
    for npc in &mut control.npcs {
        if npc.store.is_some() && npc.store_filled && npc.trading {
            npc.overflow.insert(0, QueueEntry::Trade { unit: level, param: 1, action: 4 });
        }
    }
}

/// Clear nonzero trade parameters and remove one magic item in store order per cleared action 4.
/// Retry waiting items on their current page and then the other page, retaining the new page on
/// failure. Identify placed items and dequeue them. Keep trade entries and return deleted and
/// placed IDs.
#[allow(dead_code)]
pub(crate) fn process_item_queue(t: &ItemTables, npc: &mut GameNpc) -> (Vec<u32>, Vec<u32>) {
    let mut count = 0;
    for entry in &mut npc.overflow {
        if let QueueEntry::Trade { param, action, .. } = entry
            && *param != 0
        {
            *param = 0;
            if *action == 4 {
                count += 1;
            }
        }
    }
    let mut deleted = Vec::new();
    while count > 0 {
        let Some(at) = npc.items.iter().position(|i| i.quality == QUALITY_MAGIC) else { break };
        deleted.push(npc.items.remove(at).guid);
        count -= 1;
    }
    let mut placed = Vec::new();
    let mut at = 0;
    while at < npc.overflow.len() {
        let QueueEntry::Item(item) = &npc.overflow[at] else {
            at += 1;
            continue;
        };
        let mut item = item.clone();
        let mut fits = cells_fit(t, &npc.items, &item, item.page);
        if !fits && (item.page == PAGE_TRADE1 || item.page == PAGE_TRADE2) {
            item.page = if item.page == PAGE_TRADE1 { PAGE_TRADE2 } else { PAGE_TRADE1 };
            fits = cells_fit(t, &npc.items, &item, item.page);
        }
        if !fits {
            npc.overflow[at] = QueueEntry::Item(item);
            at += 1;
            continue;
        }
        npc.overflow.remove(at);
        let page = item.page;
        item.flags |= flag::IDENTIFIED;
        let guid = item.guid;
        if place_in_grid(t, &mut npc.items, item, page).is_ok() {
            placed.push(guid);
        }
    }
    (deleted, placed)
}

/// Whether `item` has room on `page` of the store grid.
#[allow(dead_code)]
fn cells_fit(t: &ItemTables, items: &[Item], item: &Item, page: u8) -> bool {
    let (Some((width, height)), Some(row)) = (store_grid(t), t.item(item.class_id)) else { return false };
    let grid = cells(t, items, page, width, height);
    find_grid_position(&grid, width, height, usize::from(row.inv_width()), usize::from(row.inv_height())).is_some()
}

/// The game's NPC control.
#[derive(Clone, Debug, Default)]
pub(crate) struct NpcControl {
    pub(crate) npcs: Vec<GameNpc>,
}

impl NpcControl {
    /// Create one control entry per configured NPC.
    pub(crate) fn new() -> Self {
        let npcs = INIT_TABLE
            .iter()
            .map(|&(class, has_store, act)| GameNpc { class, act, store: if has_store { store_of(class) } else { None }, ..GameNpc::default() })
            .collect();
        Self { npcs }
    }

    /// Find the NPC entry by unit class.
    pub(crate) fn npc(&mut self, class: i32) -> Option<&mut GameNpc> {
        self.npcs.iter_mut().find(|n| n.class == class)
    }
}

/// Read the store page from the item type.
pub(crate) fn store_page(t: &ItemTables, item: &Item) -> u8 {
    t.item_type_row(item.item_type).map_or(PAGE_NONE, |r| r.0[ITEMTYPES_STOREPAGE])
}

/// Check for the low-quality name "Cracked" without regard to case.
pub(crate) fn cracked(n: &NpcTables, item: &Item) -> bool {
    item.quality == QUALITY_LOW && n.low_quality.get(item.file_index as usize).is_some_and(|name| name.eq_ignore_ascii_case(b"Cracked"))
}

/// Generation inputs for an item template.
pub(crate) fn template_context(class_id: i32, quality: i32, item_level: i32, expansion: bool, difficulty: u8, npc_class: i32) -> GenContext {
    GenContext {
        class_id,
        quality,
        file_index: 0,
        flags: FLAG_BOUGHT,
        item_level: if item_level <= 0 { 1 } else { item_level },
        pos: (0, 0),
        item_format: if expansion { 0x65 } else { 2 },
        expansion,
        difficulty,
        closed_non_ladder: false,
        source_class: Some(npc_class),
        source_is_player: false,
    }
}

/// The item units of the loot stream (as `summon.rs`).
pub(crate) struct LootUnits<'a>(pub(crate) &'a mut Loot);

impl ItemUnits for LootUnits<'_> {
    fn create_item_unit(&mut self) -> (u32, crate::seed::Seed, crate::seed::Seed) {
        self.0.create_item_unit()
    }

    fn unique_spawn(&mut self) -> Option<&mut [u32]> {
        Some(&mut self.0.unique_spawn)
    }
}

/// Create an identified item in cursor mode (4) from a template.
pub(crate) fn create_from_template(loot: &mut Loot, t: &ItemTables, ctx: &GenContext) -> Option<Item> {
    let mut item = create_item_instance(t, &mut LootUnits(loot), ctx)?;
    item.mode = mode::CURSOR;
    item.flags |= crate::item::generate::flag::IDENTIFIED;
    Some(item)
}

/// One repair stat update (0x3E).
pub(crate) type StatUpdate = (u32, i32, u32);

/// Charged skill stat.
const STAT_ITEM_CHARGED_SKILL: u32 = 204;
/// Magic modifier list flag (0x40) and inactive chain flag.
const LIST_FLAG_MAGIC: u32 = 0x40;
#[cfg(test)]
pub(crate) const LIST_FLAG_MAGIC_FOR_TESTS: u32 = LIST_FLAG_MAGIC;
const LIST_FLAG_INACTIVE: u32 = 0x2000;

/// Repair updates in send order and whether the item recovered from breakage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Repaired {
    pub(crate) sent: Vec<StatUpdate>,
    pub(crate) restored: bool,
}

/// Refill throwable quantity, recharge skills and restore durability in order. Repairing a broken
/// item also changes its flags. The caller handles the resulting inventory refresh.
pub(crate) fn repair_item(t: &ItemTables, item: &mut Item) -> Repaired {
    let mut out = Repaired::default();
    if !super::price::can_be_repaired(t, item) {
        return out;
    }
    let Some(row) = t.item(item.class_id) else { return out };
    let throwable = t.item_type_row(item.item_type).is_some_and(|r| r.throwable());
    if throwable && row.stackable() {
        let max = max_stack(t, item);
        item.set(stat::QUANTITY, max);
        out.sent.push((stat::QUANTITY, max, 0));
    }
    recharge_item(t.affix.charged_bits, t.affix.charged_mask, item, &mut out.sent);
    if item.flags & FLAG_BROKEN != 0 {
        // Mark the item restored and clear the broken flag.
        item.flags |= crate::item::body::FLAG_RESTORED;
        item.flags &= !FLAG_BROKEN;
        out.restored = true;
    }
    let max = max_durability(t, item);
    if max <= 0 {
        return out;
    }
    item.set(stat::DURABILITY, max);
    out.sent.push((stat::DURABILITY, max, 0));
    out
}

/// Visit up to 64 charged skills in layer order. Refill depleted entries and send the maximum in
/// both the current and maximum charge fields.
pub(crate) fn recharge_item(bits: u32, mask: u32, item: &mut Item, sent: &mut Vec<StatUpdate>) {
    let pairs = super::price::stat_values(item, STAT_ITEM_CHARGED_SKILL);
    for (layer, value) in pairs.into_iter().take(0x40) {
        let level = mask & layer;
        let skill = (layer & 0xFFFF) >> (bits & 31);
        let max = (value as u32) >> 8;
        if (value & 0xFF) < max as i32 {
            set_charged_skill_charges(bits, mask, item, skill, level, max);
            let update = (max as u8 as u32).wrapping_add(max << 8);
            let key = (skill << (bits & 31)).wrapping_add(mask & level) as u16;
            sent.push((STAT_ITEM_CHARGED_SKILL, update as i32, u32::from(key)));
        }
    }
}

/// Search magic lists newest first, then socket fillers. Assume inactive lists are skipped. Reject
/// maxima outside 1 through 255 and pack the clamped count below the maximum byte.
pub(crate) fn set_charged_skill_charges(bits: u32, mask: u32, item: &mut Item, skill: u32, level: u32, count: u32) -> bool {
    let key = (skill << (bits & 31)).wrapping_add(mask & level);
    for list in item.mods.iter_mut().rev() {
        if list.flags & LIST_FLAG_INACTIVE != 0 || list.flags & LIST_FLAG_MAGIC == 0 {
            continue;
        }
        let value = list.get(STAT_ITEM_CHARGED_SKILL, key);
        if value != 0 {
            let max = (value >> 8) as u32;
            if max.wrapping_sub(1) > 0xFE {
                return false;
            }
            let count = (count as i32).max(0).min(max as i32) as u32;
            list.set(STAT_ITEM_CHARGED_SKILL, key, ((max << 8) + (count & 0xFF)) as i32);
            return true;
        }
    }
    item.socketed.iter_mut().any(|socketed| set_charged_skill_charges(bits, mask, socketed, skill, level, count))
}

/// The NPC store uses inventory grid record 5.
pub(crate) fn store_grid(t: &ItemTables) -> Option<(usize, usize)> {
    t.inventory_grids.dimensions(NPC_INVENTORY_RECORD).map(|(w, h)| (usize::from(w), usize::from(h)))
}

/// The occupied cells of one page of `items`.
pub(crate) fn cells(t: &ItemTables, items: &[Item], page: u8, width: usize, height: usize) -> Vec<bool> {
    let mut cells = vec![false; width * height];
    for item in items.iter().filter(|i| i.mode == mode::CONTAINER && i.page == page) {
        let Some(row) = t.item(item.class_id) else { continue };
        for y in item.pos.1..item.pos.1 + i32::from(row.inv_height()) {
            for x in item.pos.0..item.pos.0 + i32::from(row.inv_width()) {
                if (0..width as i32).contains(&x) && (0..height as i32).contains(&y) {
                    cells[y as usize * width + x as usize] = true;
                }
            }
        }
    }
    cells
}

/// For NPC and gambling inventories, take the first fit. Scan columns from the right for single-row
/// items and from the left otherwise, always starting at the top.
pub(crate) fn find_grid_position_non_player(cells: &[bool], width: usize, height: usize, w: usize, h: usize) -> Option<(usize, usize)> {
    if w == 0 || h == 0 {
        return None;
    }
    let fits = |x: usize, y: usize| x + w <= width && y + h <= height && (y..y + h).all(|cy| (x..x + w).all(|cx| !cells[cy * width + cx]));
    let mut columns: Box<dyn Iterator<Item = usize>> = if h == 1 { Box::new((0..width).rev()) } else { Box::new(0..width) };
    columns.find_map(|x| (0..height).find(|&y| fits(x, y)).map(|y| (x, y)))
}

/// Automatically place the item on a store page. Return false if no space is available.
pub(crate) fn place_in_grid(t: &ItemTables, items: &mut Vec<Item>, mut item: Item, page: u8) -> Result<(), Item> {
    let Some((width, height)) = store_grid(t) else { return Err(item) };
    let Some(row) = t.item(item.class_id) else { return Err(item) };
    let grid = cells(t, items, page, width, height);
    let Some((x, y)) = find_grid_position_non_player(&grid, width, height, usize::from(row.inv_width()), usize::from(row.inv_height())) else {
        return Err(item);
    };
    item.mode = mode::CONTAINER;
    item.page = page;
    item.pos = (x as i32, y as i32);
    items.push(item);
    Ok(())
}

/// Discard items without a store page. Repair before placement, retry page 1 on page 2 and queue
/// overflow. Identify items once stocked.
pub(crate) fn stock_item(t: &ItemTables, npc: &mut GameNpc, mut item: Item) -> Option<u32> {
    let page = store_page(t, &item);
    if page == PAGE_NONE {
        return None;
    }
    item.page = page;
    repair_item(t, &mut item);
    item.flags |= flag::IDENTIFIED;
    let guid = item.guid;
    let item = match place_in_grid(t, &mut npc.items, item, page) {
        Ok(()) => return Some(guid),
        Err(item) => item,
    };
    if page != PAGE_TRADE1 {
        npc.overflow.insert(0, QueueEntry::Item(item));
        return None;
    }
    match place_in_grid(t, &mut npc.items, item, PAGE_TRADE2) {
        Ok(()) => Some(guid),
        Err(mut item) => {
            item.page = PAGE_TRADE2;
            npc.overflow.insert(0, QueueEntry::Item(item));
            None
        }
    }
}

/// Exclude monster items, quest items and player body parts.
pub(crate) fn sellable(t: &ItemTables, item: &Item) -> bool {
    let quest = t.item(item.class_id).is_some_and(|r| r.quest());
    item.flags & FLAG_MONSTER == 0 && !quest && item.item_type != TYPE_PLAYER_BODY_PART
}

/// Single-carry uniques use quality 7 and bit 2 at offset 0x2C.
pub(crate) fn carry1(n: &NpcTables, item: &Item) -> bool {
    item.quality == 7
        && item.file_index >= 0
        && n.unique_carry1.get(item.file_index as usize).copied().unwrap_or(false)
}

/// Exclude cracked, broken, personalized, ethereal, socketed and single-carry items, body parts and
/// items sold while gambling.
pub(crate) fn resellable(n: &NpcTables, item: &Item, gambling: bool) -> bool {
    !cracked(n, item)
        && item.flags & FLAG_BROKEN == 0
        && item.item_type != TYPE_PLAYER_BODY_PART
        && item.flags & flag::PLAYERNAME == 0
        && item.flags & flag::ETHEREAL == 0
        && item.socketed.is_empty()
        && !carry1(n, item)
        && !gambling
}

/// Retry quality after a generated item code mismatch.
pub(crate) const RETRY_QUALITY: i32 = QUALITY_NORMAL;

/// Check permanent stock and tier 4 and 5 healing and mana potions on Nightmare and Hell.
pub(crate) fn npc_can_sell(t: &ItemTables, n: &NpcTables, store: Option<Store>, difficulty: u8, item: &Item) -> bool {
    let code = t.item(item.class_id).map_or(0, |r| r.code());
    if difficulty > 0 && [0x2034_7068, 0x2035_7068, 0x2034_706d, 0x2035_706d].contains(&code) {
        return true;
    }
    store.and_then(|s| n.vendors.get(s.vendor)).is_some_and(|v| v.permanent.contains(&code))
}

/// Both repair commands use the same modified stack limit as the vendor's price calculation.
pub(crate) fn needs_refill(t: &ItemTables, item: &Item) -> bool {
    item.flags & flag::ETHEREAL == 0
        && t.item_type_row(item.item_type).is_some_and(|r| r.throwable())
        && t.item(item.class_id).is_some_and(|r| r.stackable())
        && current(item, stat::QUANTITY) < max_stack(t, item)
}

/// Include repairable items with missing durability, depleted replenishable stacks or missing skill
/// charges.
pub(crate) fn needs_repair(t: &ItemTables, item: &Item) -> bool {
    if !super::price::can_be_repaired(t, item) {
        return false;
    }
    if crate::item::stack::item_has_durability(t, item) {
        let max = max_durability(t, item);
        if max != 0 && current(item, stat::DURABILITY) != max {
            return true;
        }
    }
    if t.item(item.class_id).is_none() {
        return false;
    }
    if needs_refill(t, item) {
        return true;
    }
    let (charged, full) = super::price::charged_state(item);
    charged && !full
}

/// Item qualities used for socketing and imbuing.
const QUALITY_SET: i32 = 5;
const QUALITY_RARE: i32 = 6;
const QUALITY_UNIQUE: i32 = 7;
const QUALITY_CRAFTED: i32 = 8;
const QUALITY_TAMPERED: i32 = 9;
/// The Items.txt code of the Wirt's leg quest item, the one quest item the checks accept.
const CODE_LEG: u32 = u32::from_le_bytes(*b"leg ");

/// Combine the unowned item's base and active modifiers at layer zero.
fn current_stat(item: &Item, id: u32) -> i32 {
    super::price::stat_values(item, id).into_iter().filter(|&(layer, _)| layer == 0).fold(0i32, |sum, (_, v)| sum.wrapping_add(v))
}

/// All three item services reject gold and monster items.
fn gold_or_monster(t: &ItemTables, item: &Item) -> bool {
    t.item(item.class_id).is_some_and(|r| r.item_type() == crate::item::tables::item_type::GOLD) || item.flags & FLAG_MONSTER != 0
}

/// A quest item other than Wirt's leg.
fn quest_item(t: &ItemTables, item: &Item) -> bool {
    t.item(item.class_id).is_some_and(|r| r.quest()) && item.code != CODE_LEG
}

/// Imbuing requires unsocketed, equippable gear below magic quality. Only the leg is allowed among
/// quest items. Assume carried items never set bit 25 to allow throwable types.
pub(crate) fn valid_imbue_item(t: &ItemTables, item: &Item) -> bool {
    if gold_or_monster(t, item) {
        return false;
    }
    let Some(row) = t.item(item.class_id) else { return false };
    if row.bitfield1() & 1 == 0 {
        return false;
    }
    if t.item_type_row(item.item_type).is_some_and(|r| r.throwable()) {
        return false;
    }
    if quest_item(t, item) {
        return false;
    }
    if !item.socketed.is_empty() || item.flags & flag::SOCKETED != 0 {
        return false;
    }
    !(4..=9).contains(&item.quality)
}

/// Personalization requires a nameable, intact, unnamed extended item. Exclude gold, monster items,
/// player body parts and quivers.
pub(crate) fn can_be_named(t: &ItemTables, item: &Item) -> bool {
    use crate::item::tables::item_type;
    if gold_or_monster(t, item) {
        return false;
    }
    if matches!(item.item_type, item_type::PLAYER_BODY_PART | item_type::BOW_QUIVER | item_type::CROSSBOW_QUIVER) {
        return false;
    }
    if item.flags & (FLAG_BROKEN | flag::PLAYERNAME) != 0 {
        return false;
    }
    t.item(item.class_id).is_some_and(|r| !r.compact_save() && r.nameable())
}

/// Require positive socket capacity and no sockets or fillers. Exclude gold, monster items, broken
/// items and quest items other than the leg.
pub(crate) fn can_have_sockets(t: &ItemTables, item: &Item) -> bool {
    if gold_or_monster(t, item) || quest_item(t, item) {
        return false;
    }
    if item.flags & FLAG_BROKEN != 0 || !item.socketed.is_empty() || item.flags & flag::SOCKETED != 0 {
        return false;
    }
    if crate::item::generate::max_sock_count(t, item) == 0 {
        return false;
    }
    current_stat(item, stat::ITEM_NUMSOCKETS) as u8 == 0
}

/// Larzuk rolls one or two sockets for magic items within capacity. Set, rare, unique, crafted and
/// tampered items receive at most one.
pub(crate) fn larzuk_socket_count(t: &ItemTables, item: &mut Item) -> i32 {
    let mut sockets = i32::from(crate::item::generate::max_sock_count(t, item));
    match item.quality {
        QUALITY_MAGIC => {
            sockets = sockets.min(2);
            sockets = item.item_seed.draw_below(sockets) as i32 + 1;
        }
        QUALITY_SET | QUALITY_RARE | QUALITY_UNIQUE | QUALITY_CRAFTED | QUALITY_TAMPERED => sockets = sockets.min(1),
        _ => {}
    }
    sockets
}

/// Limit sockets by grid area, six and the item maximum. Set and unique items keep a positive
/// socket stat or allow one. Rare items allow two, magic four and crafted or tampered three. Clamp
/// the request to at least one and set both the flag and count.
pub(crate) fn roll_socket_count(t: &ItemTables, item: &mut Item, requested: i32) {
    let Some(row) = t.item(item.class_id) else { return };
    let area = u32::from(row.inv_width()) * u32::from(row.inv_height());
    if area == 0 {
        return;
    }
    let mut allowed = area.min(6) as i32;
    let mut wanted = requested;
    match item.quality {
        QUALITY_SET | QUALITY_UNIQUE => {
            wanted = current_stat(item, stat::ITEM_NUMSOCKETS);
            if wanted <= 0 {
                wanted = requested;
                if allowed != 0 {
                    allowed = 1;
                }
            }
        }
        QUALITY_RARE => allowed = allowed.min(2),
        QUALITY_MAGIC => allowed = allowed.min(4),
        QUALITY_CRAFTED | QUALITY_TAMPERED => allowed = allowed.min(3),
        _ => {}
    }
    let cap = i32::from(crate::item::generate::max_sock_count(t, item));
    if cap <= allowed {
        allowed = cap;
    }
    if wanted.max(1) < allowed {
        allowed = wanted.max(1);
    } else if allowed <= 0 {
        return;
    }
    item.flags |= flag::SOCKETED;
    item.set(stat::ITEM_NUMSOCKETS, allowed);
}
