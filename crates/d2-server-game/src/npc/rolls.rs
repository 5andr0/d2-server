//! Stock, upgrades, gambling and hireling offers share the NPC seed. Draw order affects every
//! subsequent roll.

use std::cmp::Ordering;

use super::{HireRow, NpcTables, Vendor};
use crate::item::tables::ItemTables;
use crate::seed::Seed;

pub(crate) const QUALITY_LOW: i32 = 1;
pub(crate) const QUALITY_NORMAL: i32 = 2;
pub(crate) const QUALITY_SUPERIOR: i32 = 3;
pub(crate) const QUALITY_MAGIC: i32 = 4;
pub(crate) const QUALITY_SET: i32 = 5;
pub(crate) const QUALITY_RARE: i32 = 6;
pub(crate) const QUALITY_UNIQUE: i32 = 7;

const CODE_RING: u32 = 0x206e_6972;
const CODE_AMULET: u32 = 0x2075_6d61;
const CODE_BOLTS: u32 = 0x2076_7163;
const CODE_ARROWS: u32 = 0x2076_7161;
const NO_UPGRADE: u32 = 0x2078_7878;
const NO_CODE: u32 = 0x2020_2020;
/// Maximum number of entries created per gamble inventory.
pub(crate) const GAMBLE_ITEMS: i32 = 14;
const ITEMS_NIGHTMARE_UPGRADE: usize = 0x19C;
const ITEMS_HELL_UPGRADE: usize = 0x1A0;

/// Equal-level gamble entries depend on this unstable ordering. Use a median-of-three pivot, skip
/// equal keys and switch to a small-array sort below nine elements.
pub(crate) fn crt_qsort<T>(v: &mut [T], cmp: impl Fn(&T, &T) -> Ordering) {
    const CUTOFF: usize = 8;
    let num = v.len();
    if num < 2 {
        return;
    }
    let gt = |v: &[T], a: usize, b: usize| cmp(&v[a], &v[b]) == Ordering::Greater;
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let (mut lo, mut hi) = (0usize, num - 1);
    loop {
        let size = hi - lo + 1;
        if size <= CUTOFF {
            // shortsort: move the maximum to the end, the first maximum wins.
            let mut h = hi;
            while h > lo {
                let mut max = lo;
                for p in lo + 1..=h {
                    if gt(v, p, max) {
                        max = p;
                    }
                }
                v.swap(max, h);
                h -= 1;
            }
        } else {
            let mut mid = lo + (size / 2);
            if gt(v, lo, mid) {
                v.swap(lo, mid);
            }
            if gt(v, lo, hi) {
                v.swap(lo, hi);
            }
            if gt(v, mid, hi) {
                v.swap(mid, hi);
            }
            let mut loguy = lo as isize;
            let mut higuy = hi as isize;
            let hi_i = hi as isize;
            loop {
                if (mid as isize) > loguy {
                    loop {
                        loguy += 1;
                        if !(loguy < mid as isize && cmp(&v[loguy as usize], &v[mid]) != Ordering::Greater) {
                            break;
                        }
                    }
                }
                if (mid as isize) <= loguy {
                    loop {
                        loguy += 1;
                        if !(loguy <= hi_i && cmp(&v[loguy as usize], &v[mid]) != Ordering::Greater) {
                            break;
                        }
                    }
                }
                loop {
                    higuy -= 1;
                    if !(higuy > mid as isize && cmp(&v[higuy as usize], &v[mid]) == Ordering::Greater) {
                        break;
                    }
                }
                if higuy < loguy {
                    break;
                }
                v.swap(loguy as usize, higuy as usize);
                if mid as isize == higuy {
                    mid = loguy as usize;
                }
            }
            higuy += 1;
            if (mid as isize) < higuy {
                loop {
                    higuy -= 1;
                    if !(higuy > mid as isize && cmp(&v[higuy as usize], &v[mid]) == Ordering::Equal) {
                        break;
                    }
                }
            }
            if (mid as isize) >= higuy {
                loop {
                    higuy -= 1;
                    if !(higuy > lo as isize && cmp(&v[higuy as usize], &v[mid]) == Ordering::Equal) {
                        break;
                    }
                }
            }
            if higuy - lo as isize >= hi_i - loguy {
                if (lo as isize) < higuy {
                    stack.push((lo, higuy as usize));
                }
                if loguy < hi_i {
                    lo = loguy as usize;
                    continue;
                }
            } else {
                if loguy < hi_i {
                    stack.push((loguy as usize, hi));
                }
                if (lo as isize) < higuy {
                    hi = higuy as usize;
                    continue;
                }
            }
        }
        match stack.pop() {
            Some((l, h)) => {
                lo = l;
                hi = h;
            }
            None => return,
        }
    }
}

/// Normal difficulty caps by act are 12, 20, 28, 36 and 45.
pub(crate) fn act_capped_level(difficulty: u8, act: Option<u8>, level: i32) -> i32 {
    if difficulty != 0 {
        return level;
    }
    match act {
        Some(act) if act < 5 => level.min([12, 20, 28, 36, 45][usize::from(act)]),
        _ => level,
    }
}

/// Roll an item's store quality.
pub(crate) fn roll_store_quality(seed: &mut Seed, item_level: i32) -> i32 {
    let roll = seed.draw() % 100;
    if item_level < 5 {
        if roll > 90 {
            return QUALITY_LOW;
        }
    } else if item_level < 10 {
        if roll > 85 {
            return QUALITY_SUPERIOR;
        }
    } else if roll >= 75 {
        return QUALITY_SUPERIOR;
    }
    QUALITY_NORMAL
}

/// Operations needed to generate vendor stock.
pub(crate) trait StoreHost {
    /// The NPC control seed.
    fn control(&mut self) -> &mut Seed;
    /// Return the created item ID or `None` when nothing was stocked.
    fn generate(&mut self, code: u32, quality: i32, item_level: i32, player_level: i32) -> Option<u32>;
    /// Set the stock quantity for bolts and arrows.
    fn fill_quantity(&mut self, guid: u32);
}

/// After stamping the trade time, generate rolled stock before permanent items.
pub(crate) fn fill_store(host: &mut dyn StoreHost, items: &ItemTables, vendor: &Vendor, store_level: i32, player_level: i32, item_format: u16) {
    let mut fails = 0;
    for entry in &vendor.trade {
        let Some(row) = items.item(entry.class) else { continue };
        if i32::from(row.level()) > store_level {
            continue;
        }
        let count = if store_level >= 0x19 { 0 } else { host.control().roll_range(entry.min, entry.max.wrapping_add(1)) as u32 };
        if row.version() >= 100 && item_format <= 99 {
            continue;
        }
        let mut made = 0u32;
        while made < count {
            let quality = roll_store_quality(host.control(), store_level);
            if host.generate(row.code(), quality, store_level, player_level).is_none() {
                fails += 1;
            }
            if fails > 0x20 {
                return;
            }
            made += 1;
        }
        // Bit 0 marks equippable items eligible for magic stock.
        if row.bitfield1() & 1 == 1 && entry.magic_lvl <= store_level {
            let bonus = if store_level >= 0x19 { host.control().roll_range(1, 3) + 1 } else { 1 };
            let mut scrolls = host.control().roll_range(entry.magic_min, entry.magic_max.wrapping_add(bonus));
            while scrolls != 0 {
                if host.generate(row.code(), QUALITY_MAGIC, store_level, player_level).is_none() {
                    fails += 1;
                }
                scrolls -= 1;
            }
        }
    }
    for &code in &vendor.permanent {
        match host.generate(code, QUALITY_NORMAL, store_level, player_level) {
            Some(guid) => {
                if code == CODE_BOLTS || code == CODE_ARROWS {
                    host.fill_quantity(guid);
                }
            }
            None => fails += 1,
        }
        if fails > 0x20 {
            break;
        }
    }
}

/// Above level 25, Nightmare and Hell stock can use exceptional, elite and difficulty-specific
/// upgrade codes.
pub(crate) fn store_upgrade(seed: &mut Seed, items: &ItemTables, code: u32, difficulty: u8, expansion: bool, item_level: i32, player_level: i32) -> u32 {
    let Some(row) = items.class_from_code(code).and_then(|c| items.item(c)) else { return code };
    if difficulty == 0 || player_level <= 0x19 {
        return code;
    }
    let level = item_level as u32;
    let valid = |c: u32| c != 0 && c != NO_CODE;
    let mut target = code;
    let r = seed.draw_below(100_000);
    if difficulty == 1 {
        if r < (level << 6).wrapping_add(4000) && valid(row.uber_code()) {
            target = row.uber_code();
        } else {
            let up = crate::item::tables::u32_at(&row.0, ITEMS_NIGHTMARE_UPGRADE);
            if up != NO_UPGRADE {
                target = up;
            }
        }
    } else {
        if expansion && r < (level << 4).wrapping_add(1000) && valid(row.ultra_code()) {
            target = row.ultra_code();
        } else if r < (level << 7).wrapping_add(5000) && valid(row.uber_code()) {
            target = row.uber_code();
        }
        let up = crate::item::tables::u32_at(&row.0, ITEMS_HELL_UPGRADE);
        if up != NO_UPGRADE {
            target = up;
        }
    }
    target
}

/// Roll expansion gambling upgrades.
pub(crate) fn gamble_upgrade(seed: &mut Seed, items: &ItemTables, class: i32, uber_mult: i32, ultra_mult: i32, level: i32, expansion: bool) -> i32 {
    if !expansion {
        return class;
    }
    let Some(row) = items.item(class) else { return class };
    let valid = |c: u32| c != 0 && c != NO_CODE;
    if !valid(row.uber_code()) {
        return class;
    }
    let Some(uber) = items.class_from_code(row.uber_code()) else { return class };
    let uber_level = i32::from(items.item(uber).map_or(0, |r| r.level()));
    let chance = level.wrapping_sub(uber_level).wrapping_mul(uber_mult).wrapping_add(1);
    if chance <= 0 {
        return class;
    }
    if (seed.draw_below(10_000) as i32) < chance {
        return uber;
    }
    if !valid(row.ultra_code()) {
        return class;
    }
    let Some(ultra) = items.class_from_code(row.ultra_code()) else { return class };
    let ultra_level = i32::from(items.item(ultra).map_or(0, |r| r.level()));
    let chance = level.wrapping_sub(ultra_level).wrapping_mul(ultra_mult).wrapping_add(1);
    if chance <= 0 {
        return class;
    }
    if (seed.draw_below(10_000) as i32) >= chance { class } else { ultra }
}

/// One gamble entry: the class, the quality and the item level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GambleRoll {
    pub(crate) class: i32,
    pub(crate) quality: i32,
    pub(crate) level: i32,
}

/// Roll gambling offers until the inventory fills. The placement callback returns false when an
/// entry does not fit.
pub(crate) fn gamble_inventory(
    seed: &mut Seed,
    items: &ItemTables,
    npc: &NpcTables,
    difficulty: u8,
    expansion: bool,
    player_level: i32,
    place: &mut dyn FnMut(&mut Seed, GambleRoll) -> bool,
) {
    if npc.gamble.is_empty() {
        return;
    }
    let Some(&[rare, set, unique, uber, ultra]) = npc.gamble_weights.get(usize::from(difficulty)) else { return };
    let total = rare.wrapping_add(set).wrapping_add(unique);
    let ring = items.class_from_code(CODE_RING).unwrap_or(0);
    let amulet = items.class_from_code(CODE_AMULET).unwrap_or(0);
    let mut count = 0;
    loop {
        let level = ((seed.draw() % 10) as i32 - 5).wrapping_add(player_level);
        let level = if level > 5 { level.min(0x63) } else { 5 };
        let limit = npc.gamble_limits.get(level as usize).copied().unwrap_or(0);
        let index = seed.draw_below(limit) as usize;
        let mut class = npc.gamble.get(index).copied().unwrap_or(0);
        let classic_skip = !expansion && items.item(class).is_none_or(|r| r.version() >= 100);
        if !expansion && items.item(class).is_none() {
            return;
        }
        if !classic_skip {
            if count < 2 {
                class = if count == 0 { ring } else { amulet };
            }
            class = gamble_upgrade(seed, items, class, uber, ultra, level, expansion);
            let mut quality = QUALITY_MAGIC;
            if total > 0 {
                let r = (seed.draw() % 100_000) as i32;
                if r < total {
                    quality = if r < unique {
                        QUALITY_UNIQUE
                    } else if r >= set.wrapping_add(unique) {
                        QUALITY_RARE
                    } else {
                        QUALITY_SET
                    };
                }
            }
            count += 1;
            if !place(seed, GambleRoll { class, quality, level }) {
                return;
            }
        }
        if count >= GAMBLE_ITEMS {
            return;
        }
    }
}

/// One hireling offer slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HireSlot {
    pub(crate) name: u16,
    pub(crate) seed: u32,
    pub(crate) active: bool,
    /// Whether the slot is offered for hire.
    pub(crate) offered: bool,
}

/// Use the seller's normal-difficulty row for the name range.
pub(crate) fn hire_names(rows: &[HireRow], expansion: bool, seller: i32) -> Option<(u16, u16)> {
    let version = if expansion { 100 } else { 0 };
    rows.iter().find(|r| r.seller == seller && r.difficulty == 1 && r.version == version).map(|r| (r.name_first, r.name_last))
}

/// Populate hireling slots and select ten offers.
pub(crate) fn init_hire_slots(seed: &mut Seed, first: u16, last: u16) -> Vec<HireSlot> {
    let count = i32::from(last) - i32::from(first) + 1;
    let mut slots = Vec::new();
    let mut k = 0i32;
    while i32::from(first) + k <= i32::from(last) && k < count {
        slots.push(HireSlot { name: (i32::from(first) + k) as u16, seed: seed.draw(), active: false, offered: false });
        k += 1;
    }
    offer_hire_slots(seed, &mut slots, count);
    slots
}

/// Select offers initially and refill an empty hiring list.
pub(crate) fn offer_hire_slots(seed: &mut Seed, slots: &mut [HireSlot], count: i32) {
    if slots.is_empty() {
        return;
    }
    for _ in 0..10 {
        let start = seed.draw_below(count) as usize;
        let mut slot = start;
        while slots[slot].offered || slots[slot].active {
            slot += 1;
            if slot as i32 >= count {
                slot = 0;
            }
            if slot == start {
                return;
            }
        }
        slots[slot].offered = true;
    }
}

/// Generated hireling stats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MercRoll {
    /// The Hireling.txt row index.
    pub(crate) row: usize,
    pub(crate) id: i32,
    pub(crate) level: i32,
    pub(crate) cost: i32,
    pub(crate) experience: i32,
}

/// Select act and difficulty rows at the first matching row's level.
fn hireling_list(rows: &[HireRow], expansion: bool, act: i32, difficulty: i32) -> Vec<usize> {
    let version = if expansion { 100 } else { 0 };
    let matches = |r: &HireRow| r.act == act + 1 && r.difficulty == difficulty + 1 && r.version == version;
    let Some(first) = rows.iter().position(matches) else { return Vec::new() };
    let level = rows[first].level;
    let mut list = vec![first];
    let mut at = first + 1;
    while let Some(next) = rows[at.min(rows.len())..].iter().position(|r| matches(r) && (level == 0 || r.level == level)) {
        list.push(at + next);
        at += next + 1;
    }
    list
}

/// Roll hireling level, cost, experience and ID.
pub(crate) fn roll_merc_stats(rows: &[HireRow], expansion: bool, player_level: i32, merc_seed: u32, act: i32, difficulty: i32) -> Option<MercRoll> {
    let list = hireling_list(rows, expansion, act, difficulty);
    if list.is_empty() {
        return None;
    }
    let mut seed = Seed::from_initial(merc_seed);
    let pick = seed.draw_below(list.len() as i32) as usize;
    let row = &rows[list[pick]];
    let (low, high) = seed.words();
    let spread = low.wrapping_mul(0x6AC6_90C5).wrapping_add(high) % 5;
    let level = (spread as i32).wrapping_add(player_level - 5).max(2);
    let diff = level - row.level;
    let level = row.level + diff;
    let cost = diff.wrapping_mul(15).wrapping_add(100).wrapping_mul(row.gold) / 100;
    let cost = cost.max(row.gold);
    let experience = (level + 1).wrapping_mul(row.exp_per_lvl).wrapping_mul(level).wrapping_mul(level).max(0);
    Some(MercRoll { row: list[pick], id: row.id, level, cost, experience })
}

/// Determine act by class first and name ID second.
pub(crate) fn merc_act(rows: &[HireRow], expansion: bool, class: i32, name: u16) -> i32 {
    let version = if expansion { 100 } else { 0 };
    rows.iter()
        .find(|r| r.class == class && r.version == version)
        .or_else(|| rows.iter().find(|r| r.name_first <= name && r.name_last >= name && r.version == version))
        .map_or(0, |r| r.act - 1)
}

/// Find the hireling row for the game mode, seller and difficulty.
pub(crate) fn hireling_entry(rows: &[HireRow], expansion: bool, seller: i32, difficulty: i32) -> Option<&HireRow> {
    let version = if expansion { 100 } else { 0 };
    rows.iter().find(|r| r.seller == seller && r.difficulty == difficulty + 1 && r.version == version)
}

/// Revival costs `level * level / 2 * 15`, capped at 50,000.
pub(crate) fn revive_cost(level: i32) -> i32 {
    let cost = (level.wrapping_mul(level) / 2).wrapping_mul(15) as u32;
    cost.min(50_000) as i32
}
