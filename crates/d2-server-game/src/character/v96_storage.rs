//! Restore the v96 records owned by a loaded player from validated save data.

use std::borrow::Borrow;

use d2_items::{item_codec::{F_COMPACT, F_IDENTIFIED, F_JUSTSAVED, F_NEW, Item, MODE_STORED, Quality}};
use d2_save::{item_save::{ItemSaveTables, SavedItemRecord, SavedPlayerItems}};
pub(super) use crate::item::inventory_grid::InventoryGrids as BackpackGrids;
use d2_items::items::ItemFlags;

pub(super) const BACKPACK_TRANSIENT_FLAGS: u32 = F_NEW | ItemFlags::NO_EQUIP | ItemFlags::INIT;

/// Retain successful backpack placements in file order, with their original
/// records and source ranges. A missing footprint or unsupported fitting root
/// leaves the entire placement unresolved. The validated save remains intact.
pub(super) fn restore_backpack(
    saved: SavedPlayerItems,
    tables: &ItemSaveTables,
    grid: [u8; 2],
) -> Option<Vec<SavedItemRecord>> {
    Some(
        place_backpack(saved.records, tables, grid)?
            .into_iter()
            .map(|(_, record)| record)
            .collect(),
    )
}

pub(super) fn place_backpack<T: Borrow<SavedItemRecord>>(
    records: impl IntoIterator<Item = T>,
    tables: &ItemSaveTables,
    [width, height]: [u8; 2],
) -> Option<Vec<(usize, T)>> {
    let (width, height) = (usize::from(width), usize::from(height));
    let mut occupied = vec![false; width * height];
    let mut placed = Vec::new();
    for (index, record) in records.into_iter().enumerate() {
        let saved = record.borrow();
        let item = &saved.item;
        if saved.parent.is_some() || item.mode != MODE_STORED || item.page != 1 {
            continue;
        }
        let footprint = tables.inventory_footprint(item.code)?;
        let x = usize::try_from(item.x).ok()?;
        let y = usize::try_from(item.y).ok()?;
        let right = x.checked_add(usize::from(footprint.width))?;
        let bottom = y.checked_add(usize::from(footprint.height))?;
        if right > width || bottom > height {
            continue;
        }
        let rows = (y..bottom).map(|row| row * width + x..row * width + right);
        if rows.clone().any(|row| occupied[row].iter().any(|&cell| cell)) {
            continue;
        }
        if !supported_root(item, tables) {
            return None;
        }
        for row in rows {
            occupied[row].fill(true);
        }
        placed.push((index, record));
    }
    Some(placed)
}

fn supported_root(item: &Item, tables: &ItemSaveTables) -> bool {
    let flags = item.flags & !(BACKPACK_TRANSIENT_FLAGS | F_JUSTSAVED);
    if flags == (F_COMPACT | F_IDENTIFIED) {
        return tables.compact_pickup_footprint(item.code).is_some()
            && item.ear.is_none()
            && item.gold.is_none()
            && item.quest_diff.is_none();
    }
    flags == F_IDENTIFIED
        && item
            .ext
            .as_ref()
            .is_some_and(|ext| ext.n_socketed == 0 && matches!(ext.quality, Quality::Normal(_)))
}

pub(super) type QuestRecords = [[u16; 48]; 3];

pub(super) fn restore_quest_records(mut banks: QuestRecords) -> QuestRecords {
    const REWARD_AWAITS: u16 = 1 << 1;
    const JUST_COMPLETED: u16 = 1 << 13;
    const CANNOT_COMPLETE_IN_GAME: u16 = 1 << 14;
    const FINISHED_IN_PREVIOUS_GAME: u16 = 1 << 15;

    for bank in &mut banks {
        // The last six words remain as saved.
        for flags in &mut bank[..42] {
            *flags &= !(JUST_COMPLETED | CANNOT_COMPLETE_IN_GAME);
            if *flags & REWARD_AWAITS != 0 {
                *flags |= FINISHED_IN_PREVIOUS_GAME;
            }
        }
    }
    banks
}

#[cfg(test)]
mod tests;
