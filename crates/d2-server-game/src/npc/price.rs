//! Calculate prices with 32-bit integer arithmetic. Transaction 0 sells to the player, 1 buys from
//! the player up to the vendor cap, 2 gambles and 3 repairs.

use std::collections::BTreeMap;

use super::NpcTables;
use crate::item::affix::{apply_percent, max_durability};
use crate::item::generate::{Item, flag};
use crate::item::stack::current;
use crate::item::tables::{ItemTables, i32_at, item_type};

pub(crate) const BUY: i32 = 0;
pub(crate) const SELL: i32 = 1;
pub(crate) const GAMBLE: i32 = 2;
pub(crate) const REPAIR: i32 = 3;

const STAT_ARMORCLASS: u32 = 31;
const STAT_QUANTITY: u32 = 70;
const STAT_DURABILITY: u32 = 72;
const STAT_ITEM_SINGLESKILL: u32 = 107;
const STAT_ITEM_CHARGED_SKILL: u32 = 204;
const STAT_REPLENISH_DURABILITY: u32 = 252;
const STAT_REPLENISH_QUANTITY: u32 = 253;
const ITEMS_COST: usize = 0xE0;
const ITEMS_GAMBLE_COST: usize = 0xD4;
const ITEMTYPES_REPAIR: usize = 0x08;
const MAGICAFFIX_MULTIPLY: usize = 0x88;
const MAGICAFFIX_ADD: usize = 0x8C;
const UNIQUE_COSTMULT: usize = 0x7C;
const UNIQUE_COSTADD: usize = 0x80;
const SET_COSTMULT: usize = 0x38;
const SET_COSTADD: usize = 0x3C;
const FLAG_BEGINNER: u32 = 0x2_0000;
const CODE_RING: u32 = 0x206e_6972;
const CODE_AMULET: u32 = 0x2075_6d61;

/// Item quality IDs.
mod quality {
    pub(super) const LOW: i32 = 1;
    pub(super) const SUPERIOR: i32 = 3;
    pub(super) const MAGIC: i32 = 4;
    pub(super) const SET: i32 = 5;
    pub(super) const RARE: i32 = 6;
    pub(super) const UNIQUE: i32 = 7;
    pub(super) const CRAFTED: i32 = 8;
    pub(super) const TAMPERED: i32 = 9;
}

/// The player inputs of one price.
pub(crate) struct PriceCtx<'a> {
    /// Player level.
    pub(crate) player_level: i32,
    /// Price reduction stat.
    pub(crate) reduced_prices: i32,
    pub(crate) difficulty: usize,
    /// Read a quest state bit.
    pub(crate) quest: &'a dyn Fn(u8, u8) -> bool,
}

fn cost(t: &ItemTables, class: i32) -> i32 {
    t.item(class).map_or(0, |r| i32_at(&r.0, ITEMS_COST))
}

/// `(a * b) / d` with the 32-bit wrap and the signed truncating division.
fn md(a: i32, b: i32, d: i32) -> i32 {
    a.wrapping_mul(b).wrapping_div(d)
}

/// Sum the base and active modifier values of one stat by layer.
pub(crate) fn stat_values(item: &Item, stat: u32) -> Vec<(u32, i32)> {
    let mut by_layer: BTreeMap<u32, i32> = BTreeMap::new();
    if let Some(&v) = item.stats.get(&stat) {
        by_layer.insert(0, v);
    }
    for list in item.mods.iter().filter(|l| l.flags & 0x2000 == 0) {
        for &(key, value) in &list.stats {
            if key >> 16 == stat {
                let e = by_layer.entry(key & 0xFFFF).or_insert(0);
                *e = e.wrapping_add(value);
            }
        }
    }
    by_layer.into_iter().filter(|e| e.1 != 0).collect()
}

/// Collect modifier bonuses for each stat, excluding formula contributions.
fn bonus_values(item: &Item) -> Vec<(u32, i32)> {
    let mut by_key: BTreeMap<u32, i32> = BTreeMap::new();
    for list in item.mods.iter().filter(|l| l.flags & 0x2000 == 0) {
        for &(key, value) in &list.stats {
            let e = by_key.entry(key).or_insert(0);
            *e = e.wrapping_add(value);
        }
    }
    by_key.into_iter().collect()
}

/// Return whether charged skills exist and whether all are full.
pub(crate) fn charged_state(item: &Item) -> (bool, bool) {
    let charges = stat_values(item, STAT_ITEM_CHARGED_SKILL);
    let full = charges.iter().all(|&(_, v)| (v & 0xFF) >= v >> 8);
    (!charges.is_empty(), full)
}

fn type_repair(t: &ItemTables, item: &Item) -> bool {
    t.item_type_row(item.item_type).is_some_and(|r| r.0[ITEMTYPES_REPAIR] != 0)
}

fn stackable(t: &ItemTables, item: &Item) -> bool {
    t.item(item.class_id).is_some_and(|r| r.stackable())
}

/// Determine replenishment eligibility from the base item type.
fn replenishable(t: &ItemTables, item: &Item) -> bool {
    let Some(class_type) = t.item(item.class_id).map(|r| r.item_type()) else { return false };
    let Some(row) = t.item_type_row(class_type) else { return false };
    row.0[ITEMTYPES_REPAIR] != 0 && throwable(t, item) && stackable(t, item) && item.flags & flag::ETHEREAL == 0
}

fn throwable(t: &ItemTables, item: &Item) -> bool {
    t.item_type_row(item.item_type).is_some_and(|r| r.throwable())
}

fn quiver(t: &ItemTables, item: &Item) -> bool {
    t.item_type_row(item.item_type).is_some_and(|r| r.quiver() != 0)
}

/// Check whether the item can be repaired.
pub(crate) fn can_be_repaired(t: &ItemTables, item: &Item) -> bool {
    if item.flags & flag::IDENTIFIED == 0 || item.flags & flag::ETHEREAL != 0 {
        return false;
    }
    let (charged, full) = charged_state(item);
    if charged && !full {
        return true;
    }
    if !type_repair(t, item) {
        return false;
    }
    replenishable(t, item) || crate::item::stack::item_has_durability(t, item)
}

/// Calculate the price adjustment for charged skills.
fn charged_skill_modifier(t: &ItemTables, n: &NpcTables, item: &Item, multiplier: i32) -> i32 {
    let bits = t.affix.charged_bits;
    let mask = t.affix.charged_mask;
    let mut total = 0i32;
    for (layer, value) in stat_values(item, STAT_ITEM_CHARGED_SKILL) {
        let skill = (layer as i32) >> (bits & 31);
        let charges = (value & 0xFF) as u32;
        let max = value >> 8;
        if (charges as i32) >= max || skill < 0 {
            continue;
        }
        let Some(row) = n.skills.get(skill as usize) else { continue };
        let level = ((mask & layer) as i32).wrapping_add(2).wrapping_add(row.req_level / 6 * 2);
        let tmp = level.wrapping_mul(multiplier);
        let level_cost = if tmp <= 0xFFFF || row.mult == 0 {
            row.mult.wrapping_mul(level).wrapping_mul(multiplier) / 1024
        } else {
            (tmp / 1024).wrapping_mul(row.mult)
        };
        let missing = (max as u32).wrapping_sub(charges);
        total = total.wrapping_add((missing.wrapping_mul(level_cost.wrapping_add(row.add) as u32) as i32).wrapping_div(max));
    }
    total
}

/// Add stat costs to the transaction prices.
fn add_stat_costs(t: &ItemTables, n: &NpcTables, item: &Item, sell: &mut i32, buy: &mut i32, repair: &mut i32, divisor: i32) {
    let (s0, b0, r0) = (*sell, *buy, *repair);
    let (mut ss, mut bs, mut rs) = (0i32, 0i32, 0i32);
    for (key, raw) in bonus_values(item) {
        let id = key >> 16;
        let layer = key & 0xFFFF;
        if raw == 0 {
            continue;
        }
        let Some(cost) = n.stat_costs.get(id as usize) else { continue };
        let val = if cost.valshift != 0 { raw >> (cost.valshift & 31) } else { raw };
        match cost.encode {
            1 => {
                let Some(skill) = n.skills.get(layer as usize) else { continue };
                let tmp = s0.wrapping_mul(val);
                let (m, a) = (skill.mult, skill.add);
                if tmp <= 0xFFFF || m == 0 {
                    ss = ss.wrapping_add(md(m.wrapping_mul(s0), val, 1024)).wrapping_add(a);
                    bs = bs.wrapping_add(md(b0.wrapping_mul(m), val, 4096)).wrapping_add(a);
                    rs = rs.wrapping_add(md(r0.wrapping_mul(m), val, 1024)).wrapping_add(a);
                } else {
                    ss = ss.wrapping_add((tmp / 1024).wrapping_mul(m)).wrapping_add(a);
                    bs = bs.wrapping_add(md(b0, val, 4096).wrapping_mul(m)).wrapping_add(a);
                    rs = rs.wrapping_add(md(r0, val, 1024).wrapping_mul(m)).wrapping_add(a);
                }
            }
            2 | 3 => {
                let skill_id = (layer as i32) >> (t.affix.charged_bits & 31);
                let level = (t.affix.charged_mask & layer) as i32;
                // Skip bonuses whose skill row is missing.
                let Some(skill) = usize::try_from(skill_id).ok().and_then(|s| n.skills.get(s)) else { continue };
                let (m, a) = (skill.mult, skill.add);
                let tmp = s0.wrapping_mul(level);
                if tmp > 0xFFFF && m != 0 {
                    ss = ss.wrapping_add((tmp / 1024).wrapping_mul(m).wrapping_add(a));
                    bs = bs.wrapping_add(md(b0, level, 4096).wrapping_mul(m).wrapping_add(a));
                    rs = rs.wrapping_add(md(r0, level, 1024).wrapping_mul(m).wrapping_add(a));
                } else {
                    ss = ss.wrapping_add(md(m.wrapping_mul(s0), level, 1024).wrapping_add(a));
                    bs = bs.wrapping_add(md(b0.wrapping_mul(m), level, 4096).wrapping_add(a));
                    rs = rs.wrapping_add(md(r0.wrapping_mul(m), level, 1024).wrapping_add(a));
                }
            }
            4 => {
                // Minimum and maximum time-dependent values.
                let max = ((val >> 12) & 0x3FF) - 0x100;
                let min = ((val >> 2) & 0x3FF) - 0x100;
                let avg = (min + max) / 2;
                let (m, a) = (cost.multiply, cost.add);
                let tmp = s0.wrapping_mul(avg);
                if tmp <= 0xFFFF || m == 0 {
                    ss = ss.wrapping_add(md(m.wrapping_mul(s0), avg, 1024).wrapping_add(a));
                    bs = bs.wrapping_add(md(b0.wrapping_mul(m), avg, 1024).wrapping_add(a));
                    rs = rs.wrapping_add(md(r0.wrapping_mul(m), avg, 1024).wrapping_add(a));
                } else {
                    ss = ss.wrapping_add((tmp / 1024).wrapping_mul(m).wrapping_add(a));
                    bs = bs.wrapping_add(md(b0, avg, 1024).wrapping_mul(m).wrapping_add(a));
                    rs = rs.wrapping_add(md(r0, avg, 1024).wrapping_mul(m).wrapping_add(a));
                }
            }
            _ => {
                let (m, a) = (cost.multiply, cost.add);
                let tmp = s0.wrapping_mul(val);
                if tmp <= 0xFFFF || m == 0 {
                    ss = ss.wrapping_add(md(m.wrapping_mul(s0), val, 1024).wrapping_add(a));
                    bs = bs.wrapping_add(md(b0.wrapping_mul(m), val, 1024).wrapping_add(a));
                    rs = rs.wrapping_add(md(r0.wrapping_mul(m), val, 1024).wrapping_add(a));
                } else {
                    ss = ss.wrapping_add((tmp / 1024).wrapping_mul(m).wrapping_add(a));
                    bs = bs.wrapping_add(md(b0, val, 1024).wrapping_mul(m).wrapping_add(a));
                    rs = rs.wrapping_add(md(r0, val, 1024).wrapping_mul(m).wrapping_add(a));
                }
            }
        }
    }
    // The sums and the divisor are unsigned.
    let div = divisor as u32;
    *sell = sell.wrapping_add((ss as u32 / div) as i32);
    *buy = buy.wrapping_add((bs as u32 / div) as i32);
    *repair = repair.wrapping_add((rs as u32 / div) as i32);
}

/// Apply staff modifiers to the sell price first and the buy price second.
fn staff_mods_modifier(t: &ItemTables, n: &NpcTables, item: &Item, p1: &mut i32, p2: &mut i32, p3: &mut i32, divisor: i32) {
    let Some(row) = t.item_type_row(item.item_type) else { return };
    // The sentinel is just past the roster. A blank column (0xff) still
    // allows single-skill affixes to contribute to the price.
    if usize::from(row.staff_mods()) == t.affix.class_skills.len() {
        return;
    }
    let (mut d1, mut d2, mut d3) = (0u32, 0u32, 0u32);
    for (layer, value) in stat_values(item, STAT_ITEM_SINGLESKILL) {
        let Some(skill) = n.skills.get(layer as usize) else { continue };
        let lvl = value.wrapping_mul(2).wrapping_sub(1);
        let (m, a) = (skill.mult, skill.add);
        let (e1, e2, e3) = if *p1 <= 0xFFFF || m == 0 {
            (m.wrapping_mul(*p1) / 1024 + a, p2.wrapping_mul(m) / 4096 + a, p3.wrapping_mul(m) / 1024 + a)
        } else {
            ((m / 1024).wrapping_mul(*p1) + a, (m / 4096).wrapping_mul(*p2) + a, p3.wrapping_mul(m / 1024) + a)
        };
        d1 = d1.wrapping_add(e1.wrapping_mul(lvl) as u32);
        d2 = d2.wrapping_add(e2.wrapping_mul(lvl) as u32);
        d3 = d3.wrapping_add(e3.wrapping_mul(lvl) as u32);
    }
    let div = divisor as u32;
    *p1 = p1.wrapping_add((d1 / div) as i32);
    *p2 = p2.wrapping_add((d2 / div) as i32);
    *p3 = p3.wrapping_add((d3 / div) as i32);
}

/// Calculate the gambling price.
pub(crate) fn gamble_price(t: &ItemTables, level: i32, item: &Item) -> i32 {
    let norm_code = t.item(item.class_id).map_or(0, |r| r.norm_code());
    let Some(norm) = t.class_from_code(norm_code).and_then(|c| t.item(c)) else { return 0 };
    if norm.code() == CODE_RING || norm.code() == CODE_AMULET {
        return i32_at(&norm.0, ITEMS_GAMBLE_COST);
    }
    let avg_stack = ((norm.max_stack() + norm.min_stack()) / 2).max(1);
    let base_cost = i32_at(&norm.0, ITEMS_COST);
    let base_level = i32::from(norm.level());
    let tier = |code: u32, div: i32| -> (i32, i32) {
        if code == 0 || code == 0x2020_2030 {
            return (0, 0);
        }
        let Some(row) = t.class_from_code(code).and_then(|c| t.item(c)) else { return (0, 0) };
        let weight = (((level as u32).wrapping_sub(u32::from(row.level())).wrapping_mul(100)) as i32 / div + 1).max(0);
        (weight, i32_at(&row.0, ITEMS_COST))
    };
    let (uber_weight, uber_cost) = tier(norm.uber_code(), 2);
    let (ultra_weight, ultra_cost) = tier(norm.ultra_code(), 4);
    let level = level.max(5);
    let over = (base_level - 0x2d).max(0);
    let left = (over - base_level / 2 + level).wrapping_mul(0xFA) / 3;
    let right = (10000 - ultra_weight - uber_weight)
        .wrapping_mul(base_cost)
        .wrapping_mul(avg_stack)
        .wrapping_add(ultra_cost.wrapping_mul(ultra_weight))
        .wrapping_add(uber_cost.wrapping_mul(uber_weight))
        / 10000;
    left.wrapping_add(right).wrapping_mul((level * 2 + 1) / 3 + 0x14) / 0xF
}

/// Calculate the requested transaction price.
pub(crate) fn transaction_cost(t: &ItemTables, n: &NpcTables, ctx: &PriceCtx<'_>, item: &Item, npc_class: i32, kind: i32) -> i32 {
    if kind == REPAIR && !can_be_repaired(t, item) {
        return 0;
    }
    if item.flags & FLAG_BEGINNER != 0 {
        return 1;
    }
    let Some(row) = t.item(item.class_id) else { return 0x7FFF_FFFF };
    let row_cost = i32_at(&row.0, ITEMS_COST);
    let quantity = current(item, STAT_QUANTITY).max(1);
    let reduced = ctx.reduced_prices.min(99);
    if kind == GAMBLE {
        if item.version >= 1 {
            let price = gamble_price(t, ctx.player_level, item);
            return if reduced != 0 { price.wrapping_sub(apply_percent(price, reduced, 100)) } else { price };
        }
        let norm = t.class_from_code(row.norm_code()).and_then(|c| t.item(c));
        return norm.map_or(0, |r| i32_at(&r.0, ITEMS_GAMBLE_COST));
    }

    let mut repair = 0i32;
    let mut max_stack = 1i32;
    let (mut sell, mut buy);
    let mut price;
    if item.flags & flag::BODYPART != 0 {
        price = i32::from(item.named.ear_level).wrapping_mul(row_cost);
        sell = price;
        buy = price;
    } else if t.is_a(item.class_id, item_type::BODY_PART) {
        let level = n.monster_levels.get(item.file_index as usize)
            .and_then(|levels| levels.get(ctx.difficulty))
            .copied().unwrap_or(0);
        price = row_cost.wrapping_add(8 * i32::from(level));
        sell = price;
        buy = price;
    } else if t.is_a(item.class_id, item_type::BOOK) {
        let per = n.book_costs.get(usize::from(item.suffixes[0])).copied().unwrap_or(0);
        price = per.wrapping_mul(quantity).wrapping_add(row_cost);
        sell = price;
        buy = price;
    } else if quiver(t, item) {
        price = row_cost.wrapping_mul(quantity) / 1024;
        sell = price;
        buy = price;
        repair = crate::item::stack::max_stack(t, item).wrapping_mul(row_cost) / 1024;
    } else {
        price = row_cost;
        sell = price;
        buy = price;
        repair = price;
        if stackable(t, item) {
            let ms = crate::item::stack::max_stack(t, item);
            max_stack = if ms > 1 { ms } else { 1 };
        }
    }

    if t.is_a(item.class_id, item_type::ANY_ARMOR) {
        let ac = current(item, STAT_ARMORCLASS);
        if row.max_ac() - row.min_ac() != -1 && row.max_ac() != 0 {
            price = row_cost.wrapping_mul(ac).wrapping_div(row.max_ac());
            sell = price;
            repair = price;
            buy = price;
        }
    }

    let identified = item.flags & flag::IDENTIFIED != 0;
    let magic_or_better = (quality::MAGIC..=quality::TAMPERED).contains(&item.quality);
    if !magic_or_better {
        staff_mods_modifier(t, n, item, &mut sell, &mut buy, &mut repair, max_stack);
        price = sell;
    }
    if identified {
        let (mut ds, mut db, mut dr) = (0i32, 0i32, 0i32);
        let affix = |m: i32, a: i32, ds: &mut i32, db: &mut i32, dr: &mut i32| {
            if price <= 0xFFFF || m == 0 {
                *ds = ds.wrapping_add(md(m, price, 1024).wrapping_add(a));
                *db = db.wrapping_add(md(m, buy, 1024).wrapping_add(a));
                *dr = dr.wrapping_add(md(m, repair, 1024).wrapping_add(a));
            } else {
                *ds = ds.wrapping_add((price / 1024).wrapping_mul(m).wrapping_add(a));
                *db = db.wrapping_add((buy / 1024).wrapping_mul(m).wrapping_add(a));
                *dr = dr.wrapping_add((repair / 1024).wrapping_mul(m).wrapping_add(a));
            }
        };
        let magic = |id: u16| t.affix.magic_line(id).map(|r| (i32_at(&r.0, MAGICAFFIX_MULTIPLY), i32_at(&r.0, MAGICAFFIX_ADD)));
        if let Some((m, a)) = magic(item.auto_magic) {
            affix(m, a, &mut ds, &mut db, &mut dr);
        }
        let mut stat_costs = false;
        let magic_affixes = |ds: &mut i32, db: &mut i32, dr: &mut i32| {
            for (m, a) in [magic(item.prefixes[0]), magic(item.suffixes[0])].into_iter().flatten() {
                affix(m, a, ds, db, dr);
            }
        };
        match item.quality {
            quality::RARE | quality::CRAFTED => {
                for k in 0..3 {
                    for (m, a) in [magic(item.prefixes[k]), magic(item.suffixes[k])].into_iter().flatten() {
                        affix(m, a, &mut ds, &mut db, &mut dr);
                    }
                }
                stat_costs = true;
            }
            quality::UNIQUE => {
                let unique = usize::try_from(item.file_index).ok().and_then(|i| t.uniques.get(i));
                if let Some(u) = unique {
                    affix(i32_at(&u.row, UNIQUE_COSTMULT), i32_at(&u.row, UNIQUE_COSTADD), &mut ds, &mut db, &mut dr);
                } else {
                    magic_affixes(&mut ds, &mut db, &mut dr);
                    stat_costs = true;
                }
            }
            quality::MAGIC => {
                magic_affixes(&mut ds, &mut db, &mut dr);
                stat_costs = true;
            }
            quality::SET => {
                if let Some(s) = usize::try_from(item.file_index).ok().and_then(|i| t.sets.get(i)) {
                    affix(i32_at(&s.row, SET_COSTMULT), i32_at(&s.row, SET_COSTADD), &mut ds, &mut db, &mut dr);
                }
            }
            quality::LOW => {
                ds = -(price / 2);
                db = -(buy / 2);
                dr = -(repair / 2);
            }
            quality::SUPERIOR | quality::TAMPERED => stat_costs = true,
            _ => {}
        }
        if stat_costs {
            add_stat_costs(t, n, item, &mut sell, &mut buy, &mut repair, max_stack);
            price = sell;
        }
        sell = price.wrapping_add(ds.wrapping_div(max_stack));
        buy = buy.wrapping_add(db.wrapping_div(max_stack));
        repair = repair.wrapping_add(dr.wrapping_div(max_stack));
        if magic_or_better {
            staff_mods_modifier(t, n, item, &mut sell, &mut buy, &mut repair, max_stack);
        }
    }

    // Include half the price of each socket filler.
    let sockets = item.socketed.iter().fold(0i32, |acc, s| acc.wrapping_add(cost(t, s.class_id) / 2));
    sell = sell.wrapping_add(sockets);
    buy = buy.wrapping_add(sockets);
    repair = repair.wrapping_add(sockets);
    if item.flags & flag::ETHEREAL != 0 {
        buy /= 4;
    }
    let mut v3 = buy;
    if t.restricted_class(item.item_type).is_some() {
        v3 /= 4;
        buy = v3;
    }
    match kind {
        SELL => {
            if item.flags & flag::ETHEREAL != 0 && crate::item::stack::item_has_durability(t, item) {
                let max = max_durability(t, item);
                if max != 0 && current(item, STAT_DURABILITY) <= 0 {
                    v3 = 0;
                }
            }
        }
        REPAIR => {
            if !quiver(t, item) && !throwable(t, item) && crate::item::stack::item_has_durability(t, item) {
                let dur = current(item, STAT_DURABILITY);
                let max = max_durability(t, item);
                v3 = buy;
                if max == 0 || dur >= max {
                    repair = 0;
                } else if current(item, STAT_REPLENISH_DURABILITY) != 0 {
                    repair = if dur < max - 1 { md(max - 1, repair, max) } else { 0 };
                } else {
                    repair = md(max - dur, repair, max);
                }
            }
        }
        _ => {}
    }

    let Some(npc) = n.npc_row(npc_class) else {
        // Vendor pricing requires a matching NPC row.
        return 0x7FFF_FFFF;
    };
    let sell_mult = npc.sell_mult;
    sell = if sell <= 0xFFFF || sell_mult == 0 { md(sell_mult, sell, 1024) } else { (sell / 1024).wrapping_mul(sell_mult) };
    // The sell multiplier gates this branch even for a purchase.
    buy = if v3 <= 0xFFFF || sell_mult == 0 { md(npc.buy_mult, v3, 1024) } else { (v3 / 1024).wrapping_mul(npc.buy_mult) };
    let mut rep = if repair <= 0xFFFF || npc.rep_mult == 0 { md(npc.rep_mult, repair, 1024) } else { (repair / 1024).wrapping_mul(npc.rep_mult) };
    for k in 0..3 {
        let quest = npc.quest_flag[k];
        if quest == 0 {
            continue;
        }
        let q = quest as u8;
        if (ctx.quest)(q, crate::quest::qs::COMPLETED) || (ctx.quest)(q, crate::quest::qs::REWARD_AWAITS) {
            let scale = |v: i32, m: i32| if v <= 0xFFFF || m == 0 { md(m, v, 1024) } else { (v / 1024).wrapping_mul(m) };
            sell = scale(sell, npc.quest_sell[k]);
            buy = scale(buy, npc.quest_buy[k]);
            rep = scale(rep, npc.quest_rep[k]);
        }
    }
    if !t.is_a(item.class_id, item_type::BOOK) && !quiver(t, item) {
        sell = sell.wrapping_mul(quantity);
        if !stackable(t, item) || !can_be_repaired(t, item) {
            buy = buy.wrapping_mul(quantity);
        } else {
            let ms = crate::item::stack::max_stack(t, item);
            if quantity < ms && current(item, STAT_REPLENISH_QUANTITY) == 0 {
                rep = rep.wrapping_mul(ms - quantity);
                buy = ms.wrapping_mul(buy).wrapping_sub(rep);
            } else {
                buy = ms.wrapping_mul(buy);
                rep = 0;
            }
        }
    }
    if kind == REPAIR && item.flags & flag::ETHEREAL == 0 {
        rep = rep.wrapping_add(charged_skill_modifier(t, n, item, 10000));
    }
    let capped_buy = buy.min(npc.max_buy[ctx.difficulty.min(2)]);
    match kind {
        SELL => capped_buy.max(1),
        REPAIR => {
            if reduced != 0 {
                rep = rep.wrapping_sub(apply_percent(rep, reduced, 100));
            }
            rep.max(1)
        }
        _ => {
            if reduced != 0 {
                sell = sell.wrapping_sub(apply_percent(sell, reduced, 100));
            }
            sell.max(1)
        }
    }
}
