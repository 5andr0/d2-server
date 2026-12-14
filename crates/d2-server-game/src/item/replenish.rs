//! Schedule durability and quantity replenishment for inventories and ground items.

use std::collections::BTreeMap;

use super::body::{FLAG_BROKEN, FLAG_RESTORED};
use super::generate::{Item, stat};
use super::ground::Loot;
use super::pickup::Update;
use super::serialize::action;
use super::stack::{current, update_item_stats};
use super::tables::ItemTables;

/// Durability and quantity replenishment rates.
pub(crate) const STAT_REPLENISH_DURABILITY: u32 = 252;
pub(crate) const STAT_REPLENISH_QUANTITY: u32 = 253;
/// Stack size bonus.
const STAT_EXTRA_STACK: u32 = 254;
/// Maximum stack size.
const MAX_STACK_CAP: i32 = 0x1FF;
/// Replenish interval numerator (`0x9C4` = 2500 frames) and reschedule floor (`0x7D` = 125 frames).
const REPLENISH_DIVISOR: i32 = 0x9C4;
const REPLENISH_MIN_DELAY: i32 = 0x7D;

/// An owner update for the area to flush. Only carried equipment can affect live combat arms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ReplenishTick {
    pub(crate) client: usize,
    pub(crate) guid: u32,
    pub(crate) stat_id: u32,
    pub(crate) value: i32,
    /// The player's equipment needs recalculation after a broken item recovered.
    pub(crate) restored: bool,
    pub(crate) max_durability: Option<i32>,
}

/// Cancel replenishment timers for an item and any socketed fillers in `timers`.
pub(crate) fn cancel_replenish_in_map(timers: &mut BTreeMap<u32, u32>, item: &Item) {
    timers.remove(&item.guid);
    for filler in &item.socketed {
        cancel_replenish_in_map(timers, filler);
    }
}

/// Include socket filler modifiers in the current stat.
pub(crate) fn item_stat_total(item: &Item, stat_id: u32) -> i32 {
    item.socketed
        .iter()
        .fold(current(item, stat_id), |acc, filler| acc.wrapping_add(current(filler, stat_id)))
}

/// Check durability including socket modifiers.
pub(crate) fn item_has_durability_full(tables: &ItemTables, item: &Item) -> bool {
    super::stack::item_has_durability(tables, item)
}

/// Include socket modifiers in the stack limit.
pub(crate) fn item_max_stack_full(tables: &ItemTables, item: &Item) -> i32 {
    let base = tables.item(item.class_id).map_or(0, |r| r.max_stack());
    base.wrapping_add(item_stat_total(item, STAT_EXTRA_STACK)).min(MAX_STACK_CAP)
}

/// Result of one replenishment attempt.
struct StatReplenishOutcome {
    /// A nonzero rate counts even at maximum.
    had_rate: bool,
    /// Next timer delay when incremented (`max(0x9C4 / rate + 1, 0x7D)`).
    reschedule_delay: Option<u32>,
    /// Owner-facing tick summary when incremented in an inventory.
    tick: Option<ReplenishTick>,
}

fn replenish_item_stat(
    tables: &ItemTables,
    item: &mut Item,
    client: Option<usize>,
    direct: Option<&mut Vec<Vec<u8>>>,
    rate_stat: u32,
    value_stat: u32,
    max_value: i32,
) -> StatReplenishOutcome {
    let rate = item_stat_total(item, rate_stat);
    if rate <= 0 {
        return StatReplenishOutcome { had_rate: false, reschedule_delay: None, tick: None };
    }
    let cur = current(item, value_stat);
    let new = cur.wrapping_add(1);
    if new > max_value {
        return StatReplenishOutcome { had_rate: true, reschedule_delay: None, tick: None };
    }
    item.set(value_stat, new);
    let mut tick = None;
    if let Some(client) = client {
        let mut restored = false;
        let mut max_durability = None;
        if let Some(direct) = direct {
            // Send the updated item stat (0x3E).
            direct.push(update_item_stats(item.guid, true, value_stat, new as u32, 0));
            if new >= 1 && item.flags & FLAG_BROKEN != 0 {
                // Restore the broken item.
                item.flags |= FLAG_RESTORED;
                item.flags &= !FLAG_BROKEN;
                restored = true;
                let max_dur = super::affix::max_durability(tables, item);
                if max_dur > 0 {
                    item.set(stat::DURABILITY, max_dur);
                    direct.push(update_item_stats(item.guid, true, stat::DURABILITY, max_dur as u32, 0));
                    max_durability = Some(max_dur);
                }
            }
        }
        tick = Some(ReplenishTick { client, guid: item.guid, stat_id: value_stat, value: new, restored, max_durability });
    }
    let delay = ((REPLENISH_DIVISOR / rate) + 1).max(REPLENISH_MIN_DELAY) as u32;
    StatReplenishOutcome { had_rate: true, reschedule_delay: Some(delay), tick }
}

fn replenish_item_one(
    tables: &ItemTables,
    item: &mut Item,
    client: Option<usize>,
    mut direct: Option<&mut Vec<Vec<u8>>>,
) -> (Option<u32>, Option<ReplenishTick>) {
    // Try durability first on intact items with durability.
    if item.flags & FLAG_BROKEN == 0 && item_has_durability_full(tables, item) {
        let max_dur = super::affix::max_durability(tables, item);
        let out = replenish_item_stat(
            tables,
            item,
            client,
            direct.as_deref_mut(),
            STAT_REPLENISH_DURABILITY,
            stat::DURABILITY,
            max_dur,
        );
        if out.had_rate {
            return (out.reschedule_delay, out.tick);
        }
    }
    // Replenish stackable quantity.
    if !tables.item(item.class_id).is_some_and(|r| r.stackable()) {
        return (None, None);
    }
    let max_stack = item_max_stack_full(tables, item);
    let out = replenish_item_stat(
        tables,
        item,
        client,
        direct,
        STAT_REPLENISH_QUANTITY,
        stat::QUANTITY,
        max_stack,
    );
    (out.reschedule_delay, out.tick)
}

impl Loot {
    /// Schedule durability regeneration after `2500 / rate + 1` frames for a nonzero rate without a
    /// pending timer.
    pub(crate) fn refresh_durability(&mut self, item: &Item, frame: u32) -> bool {
        let rate = item_stat_total(item, STAT_REPLENISH_DURABILITY);
        if rate <= 0 || self.replenish_timers.contains_key(&item.guid) {
            return false;
        }
        let due = frame.wrapping_add(((REPLENISH_DIVISOR / rate) + 1) as u32);
        self.replenish_timers.insert(item.guid, due);
        true
    }

    /// Schedule quantity regeneration after `2500 / rate + 1` frames for a nonzero rate without a
    /// pending timer.
    pub(crate) fn refresh_quantity(&mut self, item: &Item, frame: u32) -> bool {
        self.refresh_quantity_at_rate(item.guid, item_stat_total(item, STAT_REPLENISH_QUANTITY), frame)
    }

    pub(crate) fn refresh_quantity_at_rate(&mut self, guid: u32, rate: i32, frame: u32) -> bool {
        if rate <= 0 || self.replenish_timers.contains_key(&guid) {
            return false;
        }
        let due = frame.wrapping_add(((REPLENISH_DIVISOR / rate) + 1) as u32);
        self.replenish_timers.insert(guid, due);
        true
    }

    /// Try durability before quantity so both share one timer.
    pub(crate) fn refresh_item_replenish(&mut self, item: &Item, frame: u32) {
        self.refresh_durability(item, frame);
        self.refresh_quantity(item, frame);
    }

    /// Arm replenishment timers on an item and any socketed fillers.
    pub(crate) fn refresh_item_and_fillers_replenish(&mut self, item: &Item, frame: u32) {
        self.refresh_item_replenish(item, frame);
        for filler in &item.socketed {
            self.refresh_item_and_fillers_replenish(filler, frame);
        }
    }

    /// Cancel replenishment timers for an item and any socketed fillers.
    pub(crate) fn cancel_item_replenish(&mut self, item: &Item) {
        cancel_replenish_in_map(&mut self.replenish_timers, item);
    }

    /// Schedule durability recovery for a carried item by client and ID.
    pub(crate) fn refresh_durability_by_guid(&mut self, client: usize, guid: u32, frame: u32) {
        let item = self
            .inventories
            .iter()
            .find(|i| i.client == client)
            .and_then(|inv| inv.items.iter().find(|i| i.guid == guid))
            .cloned();
        if let Some(item) = item {
            self.refresh_durability(&item, frame);
        }
    }

    #[cfg(test)]
    pub(crate) fn tick_replenish(&mut self, frame: u32) -> Vec<ReplenishTick> {
        self.tick_replenish_with_summons(frame, &mut BTreeMap::new())
    }

    /// Process every item regeneration timer due at this frame. An Iron Golem
    /// keeps the ground item's ID and deadline when it takes the item.
    pub(crate) fn tick_replenish_with_summons(&mut self, frame: u32, summons: &mut BTreeMap<u32, Vec<Item>>) -> Vec<ReplenishTick> {
        self.current_frame = frame;
        let due: Vec<u32> = self
            .replenish_timers
            .iter()
            .filter_map(|(&guid, &at)| (at <= frame).then_some(guid))
            .collect();
        if due.is_empty() {
            return Vec::new();
        }
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let mut ticks = Vec::new();
        for guid in due {
            self.replenish_timers.remove(&guid);
            let carried = self.inventories.iter_mut().map(|inv| (inv, None));
            let bodies = self.corpses.iter_mut().map(|body| (&mut body.inventory, Some(body.owner_client)));
            let target = carried.chain(bodies).find_map(|(inv, owner)| {
                let idx = inv.position(guid)?;
                Some((inv, idx, owner))
            });
            if let Some((inv, idx, body_owner)) = target {
                let client = body_owner.unwrap_or(inv.client);
                let mut direct = Vec::new();
                let (delay, tick) = replenish_item_one(tables, &mut inv.items[idx], Some(client), Some(&mut direct));
                if let Some(mut tick) = tick {
                    if tick.restored {
                        if inv.items[idx].mode == super::generate::mode::EQUIPMENT {
                            let restored = inv.items[idx].clone();
                            super::stats::update_primary_weapon(tables, inv, &restored);
                        }
                        inv.upsert(guid, Update::UnitEx(action::UPDATE_STATS));
                        inv.refresh = true;
                        inv.validate_skills = true;
                        tick.restored = body_owner.is_none();
                    }
                    // A body has its own equipment but shares the player's client. Send the
                    // stat change privately, leaving any equipment refresh on the body.
                    if body_owner.is_some() {
                        self.inventory(client).direct.extend(direct);
                    } else {
                        inv.direct.extend(direct);
                    }
                    ticks.push(tick);
                }
                if let Some(delay) = delay {
                    self.replenish_timers.insert(guid, frame.wrapping_add(delay));
                }
                continue;
            }
            // Neither ground items nor monster equipment have a player item
            // owner, even when a client controls the monster.
            let ground = self.items.iter_mut().map(|g| &mut g.item);
            let hirelings = self.hirelings.iter_mut().flat_map(|h| &mut h.inventory.items);
            if let Some(item) = ground.chain(hirelings).chain(summons.values_mut().flatten()).find(|item| item.guid == guid) {
                let (delay, _) = replenish_item_one(tables, item, None, None);
                if let Some(delay) = delay {
                    self.replenish_timers.insert(guid, frame.wrapping_add(delay));
                }
            }
        }
        ticks
    }
}

#[cfg(test)]
mod corpse_tests;
#[cfg(test)]
mod sites_tests;
