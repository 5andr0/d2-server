//! Rolls affixes and applies properties to item stat lists for item formats 1 and later. The
//! generator rejects legacy format 0 before this step.

use super::drop::quality;
use super::generate::{GenContext, Item, flag, has_durability, max_sock_count, stat};
use super::tables::{ItemTables, MagicAffix, Property, item_type};

/// Item types used in affix eligibility checks.
mod itype {
    pub(super) const SHIELD: i32 = 2;
    pub(super) const BOOTS: i32 = 15;
    pub(super) const GLOVES: i32 = 16;
    pub(super) const BELT: i32 = 19;
    pub(super) const SCEPTER: i32 = 24;
    pub(super) const WAND: i32 = 25;
    pub(super) const STAFF: i32 = 26;
    pub(super) const BOW: i32 = 27;
    pub(super) const CROSSBOW: i32 = 35;
    pub(super) const JEWEL: i32 = 58;
}

/// Additional stat IDs used by item properties.
mod st {
    pub(super) const ITEM_ARMOR_PERCENT: i32 = 16;
    pub(super) const ITEM_MAXDAMAGE_PERCENT: u32 = 17;
    pub(super) const ITEM_MINDAMAGE_PERCENT: u32 = 18;
    pub(super) const POISONMAXDAM: i32 = 58;
    pub(super) const ITEM_SINGLESKILL: u32 = 107;
    pub(super) const ITEM_INDESTRUCTIBLE: u32 = 152;
    pub(super) const POISON_COUNT: u32 = 326;
}

/// The five partial-set bonus states.
pub(crate) const SET_STATES: [u16; 5] = [0xA5, 0xA6, 0xA7, 0xA8, 0xA9];

/// One modifier stat list attached to an item: its state, its flags (0x2000 = inactive chain)
/// and the `(stat << 16 | param, value)` entries in key order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModList {
    pub(crate) state: u16,
    pub(crate) flags: u32,
    pub(crate) stats: Vec<(u32, i32)>,
}

fn key(stat: u32, param: u32) -> u32 {
    (stat << 16) | (param & 0xFFFF)
}

impl ModList {
    pub(crate) fn get(&self, stat: u32, param: u32) -> i32 {
        let k = key(stat, param);
        self.stats.binary_search_by_key(&k, |e| e.0).map_or(0, |i| self.stats[i].1)
    }

    /// Add to a stat and remove the entry if the sum is zero.
    pub(crate) fn add(&mut self, stat: u32, param: u32, value: i32) {
        let k = key(stat, param);
        match self.stats.binary_search_by_key(&k, |e| e.0) {
            Ok(i) => {
                let v = self.stats[i].1.wrapping_add(value);
                if v == 0 {
                    self.stats.remove(i);
                } else {
                    self.stats[i].1 = v;
                }
            }
            Err(i) => {
                if value != 0 {
                    self.stats.insert(i, (k, value));
                }
            }
        }
    }

    /// Replace a stat or remove it when the new value is zero.
    pub(crate) fn set(&mut self, stat: u32, param: u32, value: i32) {
        let k = key(stat, param);
        match self.stats.binary_search_by_key(&k, |e| e.0) {
            Ok(i) => {
                if value == 0 {
                    self.stats.remove(i);
                } else {
                    self.stats[i].1 = value;
                }
            }
            Err(i) => {
                if value != 0 {
                    self.stats.insert(i, (k, value));
                }
            }
        }
    }

    fn inactive(&self) -> bool {
        self.flags & 0x2000 != 0
    }
}

/// The chains newest first: the active chain, or the inactive one.
fn chain(item: &Item, inactive: bool) -> impl Iterator<Item = usize> + '_ {
    (0..item.mods.len()).rev().filter(move |&i| item.mods[i].inactive() == inactive)
}

/// Find the newest list in the selected chain matching the state and any requested flag.
pub(crate) fn get_stat_list(item: &Item, state: u16, flags: u32) -> Option<usize> {
    let f = flags & !0x2000;
    chain(item, flags & 0x2000 != 0).find(|&i| item.mods[i].state == state && (f == 0 || item.mods[i].flags & f != 0))
}

/// Search both chains by nonzero state, otherwise match flags in the selected chain.
pub(crate) fn find_list(item: &Item, state: u16, flags: u32) -> Option<usize> {
    if state != 0 {
        return chain(item, false).chain(chain(item, true)).find(|&i| item.mods[i].state == state);
    }
    let f = flags & !0x2000;
    chain(item, flags & 0x2000 != 0).find(|&i| item.mods[i].flags & f != 0)
}

/// Reuse a matching list or append an empty one.
fn list_mut(item: &mut Item, state: u16, flags: u32) -> &mut ModList {
    let index = match find_list(item, state, flags) {
        Some(i) => i,
        None => {
            item.mods.push(ModList { state, flags, stats: Vec::new() });
            item.mods.len() - 1
        }
    };
    &mut item.mods[index]
}

/// The modifier total of `stat` over the active lists (no `op` contributions).
pub(crate) fn mod_total(item: &Item, stat: u32) -> i32 {
    item.mods.iter().filter(|l| !l.inactive()).map(|l| l.get(stat, 0)).fold(0, i32::wrapping_add)
}

/// Large operands can trigger division before multiplication, changing integer rounding.
pub(crate) fn apply_percent(value: i32, percent: i32, hundred: i32) -> i32 {
    if hundred == 0 {
        return 0;
    }
    if value > 0x10_0000 {
        if hundred <= value >> 4 {
            return (value / hundred).wrapping_mul(percent);
        }
    } else {
        if percent <= 0x1_0000 {
            return value.wrapping_mul(percent) / hundred;
        }
        if hundred <= percent >> 4 {
            return (percent / hundred).wrapping_mul(value);
        }
    }
    (i64::from(value) * i64::from(percent) / i64::from(hundred)) as i32
}

/// Roll inclusively on the item seed. Fixed values consume no draw.
fn roll_value(item: &mut Item, min: i32, max: i32) -> i32 {
    if min == max {
        return min;
    }
    let (lo, hi) = if max < min { (max, min) } else { (min, max) };
    if lo >= hi {
        return lo;
    }
    (item.item_seed.draw_below(hi.wrapping_sub(lo).wrapping_add(1)) as i32).wrapping_add(lo)
}

/// Ordinary properties roll on the item itself. Runewords roll on the last rune and attach their
/// modifiers to the container.
enum Pair<'a> {
    Same(&'a mut Item),
    Split { target: &'a mut Item, source: &'a mut Item },
}

impl Pair<'_> {
    fn source(&self) -> &Item {
        match self {
            Pair::Same(item) => item,
            Pair::Split { source, .. } => source,
        }
    }

    fn source_mut(&mut self) -> &mut Item {
        match self {
            Pair::Same(item) => item,
            Pair::Split { source, .. } => source,
        }
    }

    fn target_mut(&mut self) -> &mut Item {
        match self {
            Pair::Same(item) => item,
            Pair::Split { target, .. } => target,
        }
    }

    /// Prefer the container's class when applying a socketed property.
    fn damage_class_id(&self) -> i32 {
        match self {
            Pair::Same(item) => item.class_id,
            Pair::Split { target, .. } => target.class_id,
        }
    }
}

struct Ctx<'a> {
    t: &'a ItemTables,
    /// Property source type.
    kind: u32,
    prop: Property,
    set: bool,
    state: u16,
    flags: u32,
}

impl Ctx<'_> {
    /// Add a property value to the item's modifier list.
    fn add(&self, item: &mut Item, stat: i32, param: u32, value: i32) -> i32 {
        if value == 0 {
            return 0;
        }
        let Some(save) = usize::try_from(stat).ok().and_then(|s| self.t.stat_save.get(s)) else { return 0 };
        let shifted = value.wrapping_shl(u32::from(save.val_shift) & 31);
        let set = self.set;
        let list = list_mut(item, self.state, self.flags);
        if set {
            list.set(stat as u32, param, shifted);
            if stat == st::POISONMAXDAM && list.get(st::POISON_COUNT, 0) == 0 {
                list.set(st::POISON_COUNT, 0, 1);
            }
        } else {
            list.add(stat as u32, param, shifted);
            if stat == st::POISONMAXDAM {
                list.add(st::POISON_COUNT, 0, 1);
            }
        }
        value
    }

    fn base_row(&self, item: &Item) -> Option<super::tables::ItemRow> {
        // Look up the base item by code.
        self.t.class_from_code(item.code).and_then(|c| self.t.item(c)).cloned()
    }

    fn throwable(&self, item: &Item) -> bool {
        self.t.item_type_row(item.item_type).is_some_and(|r| r.throwable())
    }

    /// Adjust enhanced properties for the item's base stats.
    fn maximize(&self, item: &mut Item, stat_id: i32) {
        let Some(row) = self.base_row(item) else { return };
        match stat_id {
            st::ITEM_ARMOR_PERCENT | 31 => {
                if self.t.is_a(item.class_id, item_type::ANY_ARMOR) && row.max_ac() != 0 {
                    let mut ac = item.stat(stat::ARMORCLASS).wrapping_add(1);
                    if ac <= row.max_ac() {
                        ac = row.max_ac().wrapping_add(1);
                    }
                    item.set(stat::ARMORCLASS, ac);
                }
            }
            17 | 22 => {
                if self.t.is_a(item.class_id, item_type::WEAPON) {
                    if row.max_dam() != 0 {
                        item.set(stat::MAXDAMAGE, i32::from(row.max_dam()));
                    }
                    if row.max_dam2() != 0 {
                        item.set(stat::SECONDARY_MAXDAMAGE, i32::from(row.max_dam2()));
                    }
                    if self.throwable(item) && row.max_mis_dam() != 0 {
                        item.set(stat::ITEM_THROW_MAXDAMAGE, i32::from(row.max_mis_dam()));
                    }
                }
            }
            18 | 21 => {
                if self.t.is_a(item.class_id, item_type::WEAPON) {
                    if row.min_dam() != 0 {
                        item.set(stat::MINDAMAGE, i32::from(row.min_dam()));
                    }
                    if row.min_dam2() != 0 {
                        item.set(stat::SECONDARY_MINDAMAGE, i32::from(row.min_dam2()));
                    }
                    if self.throwable(item) && row.min_mis_dam() != 0 {
                        item.set(stat::ITEM_THROW_MINDAMAGE, i32::from(row.min_mis_dam()));
                    }
                }
            }
            _ => {}
        }
    }

    /// Apply minimum or maximum damage.
    fn add_damage(&self, pair: &mut Pair<'_>, mut rolled: i32, max: bool) -> i32 {
        let Some(row) = self.t.item(pair.damage_class_id()).cloned() else { return 0 };
        if rolled == 0 {
            rolled = roll_value(pair.source_mut(), self.prop.min, self.prop.max);
        }
        let (one, two, missile) =
            if max { (row.max_dam(), row.max_dam2(), row.max_mis_dam()) } else { (row.min_dam(), row.min_dam2(), row.min_mis_dam()) };
        let (s1, s2, s3) = if max { (22, 24, 160) } else { (21, 23, 159) };
        let clamp = |base: u8| -> i32 {
            if base > 0 && i32::from(base).wrapping_add(rolled) <= 0 {
                if max { -i32::from(base) } else { 1 - i32::from(base) }
            } else {
                rolled
            }
        };
        let weapon = self.t.is_a(pair.source().class_id, item_type::WEAPON);
        if !weapon || one != 0 || two == 0 {
            let v = clamp(one);
            if v != 0 {
                self.add(pair.target_mut(), s1, 0, v);
            }
        }
        if !weapon || two != 0 || one == 0 {
            let v = clamp(two);
            if v != 0 {
                self.add(pair.target_mut(), s2, 0, v);
            }
        }
        if weapon && !self.throwable(pair.source()) {
            return rolled;
        }
        let v = clamp(missile);
        if v != 0 {
            self.add(pair.target_mut(), s3, 0, v);
        }
        rolled
    }

    /// Apply enhanced damage.
    fn enhanced_damage(&self, pair: &mut Pair<'_>, mut percent: i32) -> i32 {
        if percent == 0 {
            percent = roll_value(pair.source_mut(), self.prop.min, self.prop.max);
        }
        let Some(row) = self.t.item(pair.damage_class_id()).cloned() else { return 0 };
        let weapon = self.t.is_a(pair.source().class_id, item_type::WEAPON);
        if let Some(base) = self.base_row(pair.source()).filter(|_| weapon) {
            let throwable = self.throwable(pair.source());
            let src = pair.source_mut();
            if base.min_dam() != 0 {
                src.set(stat::MINDAMAGE, i32::from(base.min_dam()));
            }
            if base.min_dam2() != 0 {
                src.set(stat::SECONDARY_MINDAMAGE, i32::from(base.min_dam2()));
            }
            if throwable && base.min_mis_dam() != 0 {
                src.set(stat::ITEM_THROW_MINDAMAGE, i32::from(base.min_mis_dam()));
            }
            if base.max_dam() != 0 {
                src.set(stat::MAXDAMAGE, i32::from(base.max_dam()));
            }
            if base.max_dam2() != 0 {
                src.set(stat::SECONDARY_MAXDAMAGE, i32::from(base.max_dam2()));
            }
            if throwable && base.max_mis_dam() != 0 {
                src.set(stat::ITEM_THROW_MAXDAMAGE, i32::from(base.max_mis_dam()));
            }
        }
        let max = i32::from(row.max_dam2().max(row.max_dam()));
        if weapon && apply_percent(max, percent, 100).wrapping_add(max) <= max {
            return self.add_damage(pair, 1, true);
        }
        self.add(pair.target_mut(), st::ITEM_MINDAMAGE_PERCENT as i32, 0, percent);
        self.add(pair.target_mut(), st::ITEM_MAXDAMAGE_PERCENT as i32, 0, percent);
        percent
    }

    /// The `(item level - reqlevel) / 4 + 1` and negative-scale skill levels of functions 11 and 19.
    fn negative_level(&self, item: &Item, skill: i32, level: i32) -> i32 {
        let req = self.t.affix.req_level(skill);
        let mut div = 99i32.wrapping_sub(req);
        if div < 1 {
            div = 1;
        }
        div = (div / level).wrapping_neg();
        if div < 1 {
            div = 1;
        }
        let l = item.item_level.wrapping_sub(req) / div;
        if l <= 0 { 1 } else { l }
    }

    /// One properties.txt function.
    fn call(&self, pair: &mut Pair<'_>, func: u8, set_k: u8, stat_k: u16, val_k: u16, rolled: i32) -> i32 {
        let stat_id = i32::from(stat_k as i16);
        let ctx = Ctx { set: set_k != 0, ..*self };
        let p = self.prop;
        match func {
            1 | 2 => {
                if func == 2 || ctx.kind == 1 {
                    ctx.maximize(pair.source_mut(), stat_id);
                }
                let v = roll_value(pair.source_mut(), p.min, p.max);
                ctx.add(pair.target_mut(), stat_id, 0, v)
            }
            3 | 4 => {
                if func == 4 || ctx.kind == 1 {
                    ctx.maximize(pair.source_mut(), stat_id);
                }
                let v = if rolled == 0 { roll_value(pair.source_mut(), p.min, p.max) } else { rolled };
                ctx.add(pair.target_mut(), stat_id, 0, v)
            }
            5 => ctx.add_damage(pair, rolled, false),
            6 => ctx.add_damage(pair, rolled, true),
            7 => ctx.enhanced_damage(pair, rolled),
            8 => {
                let v = if rolled == 0 { roll_value(pair.source_mut(), p.min, p.max) } else { rolled };
                ctx.add(pair.target_mut(), stat_id, 0, v)
            }
            9 | 10 => {
                let mut v = rolled;
                if v == 0 {
                    v = roll_value(pair.source_mut(), p.min, p.max);
                    if v == 0 {
                        return 0;
                    }
                }
                if func == 9 {
                    if p.param < 0 || p.param as usize >= self.t.affix.skills.len() {
                        return 0;
                    }
                    ctx.add(pair.target_mut(), stat_id, p.param as u32, v)
                } else {
                    let layer = p.param % 3 + p.param / 3 * 8;
                    ctx.add(pair.target_mut(), stat_id, layer as u32, v)
                }
            }
            11 => {
                let skill = p.param;
                if skill < 0 || skill as usize >= self.t.affix.skills.len() {
                    return 0;
                }
                let charges = if p.min <= 0 { 5 } else { p.min };
                let mut level = p.max;
                if level == 0 {
                    let req = self.t.affix.req_level(skill);
                    level = (pair.source().item_level.wrapping_sub(req) / 4 + 1).max(1).min(self.t.affix.max_level(skill));
                } else if level < 0 {
                    level = ctx.negative_level(pair.source(), skill, level);
                }
                ctx.add(pair.target_mut(), stat_id, ((skill << 6) + (level & 0x3F)) as u32, charges)
            }
            12 => {
                let r = roll_value(pair.source_mut(), p.min, p.max);
                ctx.add(pair.target_mut(), stat_id, r as u32, p.param)
            }
            13 => {
                if ctx.kind == 1 {
                    ctx.maximize(pair.source_mut(), stat_id);
                }
                let v = roll_value(pair.source_mut(), p.min, p.max);
                let r = ctx.add(pair.target_mut(), stat_id, 0, v);
                if r != 0 {
                    let max = max_durability(self.t, pair.source());
                    if max > 0 {
                        pair.source_mut().set(stat::DURABILITY, max);
                    }
                }
                r
            }
            14 => {
                let item = pair.source_mut();
                let Some(row) = self.t.item(item.class_id) else { return 0 };
                let area = u32::from(row.inv_width()) * u32::from(row.inv_height());
                let mut value: i32 = if area < 7 { area as i32 } else { 6 };
                if area == 0 {
                    return 0;
                }
                let cap = i32::from(max_sock_count(self.t, item));
                if cap <= value {
                    value = cap;
                }
                let mut v = rolled;
                if rolled <= 0 {
                    v = roll_value(item, p.min, p.max);
                    if v <= 0 {
                        v = p.param;
                    }
                }
                if v.max(1) < value {
                    value = v.max(1);
                } else if value <= 0 {
                    return 0;
                }
                item.flags |= flag::SOCKETED;
                item.set(stat::ITEM_NUMSOCKETS, value);
                value
            }
            15 | 16 => {
                let v = if func == 15 { p.min } else { p.max };
                if func == 15 && stat_id == 21 {
                    ctx.add_damage(pair, v, false);
                } else if func == 16 && stat_id == 22 {
                    ctx.add_damage(pair, v, true);
                } else {
                    ctx.add(pair.target_mut(), stat_id, 0, v);
                }
                v
            }
            17 => {
                let mut v = p.param;
                if v == 0 {
                    v = roll_value(pair.source_mut(), p.min, p.max);
                    if v == 0 {
                        return 0;
                    }
                }
                if stat_id == 22 {
                    ctx.add_damage(pair, v, true);
                } else {
                    ctx.add(pair.target_mut(), stat_id, 0, v);
                }
                v
            }
            18 => {
                if stat_id < 0 || stat_id as usize >= self.t.stat_save.len() {
                    return 0;
                }
                let min = p.min.wrapping_add(0x100).clamp(0, 0x3FF);
                let timer = p.max.wrapping_add(0x100).clamp(0, 0x3FF);
                let charges = p.param.clamp(0, 3);
                list_mut(pair.target_mut(), self.state, self.flags).set(stat_id as u32, 0, charges + timer * 0x1000 + min * 4);
                timer
            }
            19 => {
                let skill = p.param;
                if skill < 0 || skill as usize >= self.t.affix.skills.len() {
                    return 0;
                }
                let mut level = p.max;
                if level == 0 {
                    let req = self.t.affix.req_level(skill);
                    level = pair.source().item_level.wrapping_sub(req) / 4 + 1;
                    let clamped = level.max(1);
                    let max = self.t.affix.max_level(skill);
                    if clamped < max {
                        if level <= 1 {
                            level = 1;
                        }
                    } else {
                        level = max;
                    }
                } else if level < 0 {
                    level = ctx.negative_level(pair.source(), skill, level);
                }
                let mut max = p.min;
                if max == 0 {
                    max = 5;
                } else {
                    if max < 0 {
                        let scaled = max.wrapping_neg().wrapping_mul(level);
                        max = max.wrapping_neg() + scaled / 8;
                    }
                    if max > 1 {
                        if max >= 0xFF {
                            max = 0xFF;
                        }
                    } else {
                        max = 1;
                    }
                }
                let eighth = max / 8;
                let initial = pair.source_mut().item_seed.draw_below(max - eighth) as i32;
                let shifted = (skill as u32) << (self.t.affix.charged_bits & 31);
                let low = (shifted as u16).wrapping_add(self.t.affix.charged_mask as u16 & level as u16);
                let param = ((shifted >> 16) << 16) | u32::from(low);
                let value = (initial.wrapping_add(1).wrapping_add(eighth) & 0xFF) + (max << 8);
                list_mut(pair.target_mut(), self.state, self.flags).set(stat_id as u32, param, value);
                max
            }
            20 => {
                if self.t.stat_save.len() <= 0x98 {
                    return 0;
                }
                list_mut(pair.target_mut(), self.state, self.flags).add(st::ITEM_INDESTRUCTIBLE, 0, 1);
                1
            }
            21 => {
                let v = roll_value(pair.source_mut(), p.min, p.max);
                ctx.add(pair.target_mut(), stat_id, u32::from(val_k), v)
            }
            22 => {
                let v = roll_value(pair.source_mut(), p.min, p.max);
                ctx.add(pair.target_mut(), stat_id, u32::from(p.param as u16), v)
            }
            23 => {
                let item = pair.source_mut();
                if item.flags & flag::ETHEREAL != 0 {
                    return 0;
                }
                if has_durability(self.t, item) {
                    super::generate::apply_ethereal_bonus(self.t, item);
                    return 1;
                }
                0
            }
            24 => {
                let v = if rolled == 0 { roll_value(pair.source_mut(), p.min, p.max) } else { rolled };
                ctx.add(pair.target_mut(), stat_id, p.param as u32, v)
            }
            36 => {
                let r = roll_value(pair.source_mut(), p.min, p.max);
                ctx.add(pair.target_mut(), stat_id, r as u32, i32::from(val_k as i16))
            }
            _ => 0,
        }
    }
}

/// Maximum durability is zero without a base maximum. Otherwise combine the base, active modifiers
/// and operations 1 and 13 from ItemStatCost. Percentage bonuses scale the base maximum.
pub(crate) fn max_durability(t: &ItemTables, item: &Item) -> i32 {
    let base = item.stat(stat::MAXDURABILITY);
    if base == 0 {
        return 0;
    }
    let mut total = base.wrapping_add(mod_total(item, stat::MAXDURABILITY));
    let Some(cost) = t.stat_costs.get(stat::MAXDURABILITY as usize) else { return total };
    if !cost.referenced_by_op_stat {
        return total;
    }
    for rel in &cost.relations {
        match rel.source_op {
            0 => break,
            1 | 13 => {
                let source = u32::from(rel.source_stat);
                let v = item.stat(source).wrapping_add(mod_total(item, source));
                if v != 0 {
                    total = total.wrapping_add(apply_percent(base, v, 100));
                }
            }
            // No other operation targets maximum durability in these tables.
            _ => {}
        }
    }
    total
}

fn apply_property_pair(t: &ItemTables, pair: &mut Pair<'_>, kind: u32, prop: Property, state: u16, flags: u32) {
    let Some(group) = t.property_group(prop.code) else {
        return apply_property_row(t, pair, kind, prop, state, flags);
    };
    let apply = |pair: &mut Pair<'_>, choice: &super::tables::Choice| {
        let param = roll_value(pair.source_mut(), choice.param.0, choice.param.1);
        let property = Property { code: choice.code, param, min: choice.value.0, max: choice.value.1 };
        apply_property_row(t, pair, kind, property, state, flags);
    };
    if group.mode == 0 {
        for choice in &group.choices {
            apply(pair, choice);
        }
        return;
    }
    if !matches!(group.mode, 1 | 2) {
        return;
    }
    // The parent property's bounds select the number of draws. Mode two
    // withdraws each winner before the next draw, retaining file order.
    let count = roll_value(pair.source_mut(), prop.min, prop.max);
    let mut choices = group.choices.clone();
    for _ in 0..count {
        let Some(total) = choices.iter().try_fold(0i32, |sum, choice| sum.checked_add(choice.weight)) else { return };
        if total == 0 {
            break;
        }
        let mut roll = pair.source_mut().item_seed.draw_below(total) as i32;
        for choice in &mut choices {
            roll -= choice.weight;
            if roll < 0 {
                apply(pair, choice);
                if group.mode == 2 {
                    choice.weight = 0;
                }
                break;
            }
        }
    }
}

fn apply_property_row(t: &ItemTables, pair: &mut Pair<'_>, kind: u32, prop: Property, state: u16, flags: u32) {
    let Some(row) = usize::try_from(prop.code).ok().and_then(|c| t.affix.properties.get(c)).cloned() else { return };
    let ctx = Ctx { t, kind, prop, set: false, state, flags };
    let mut rolled = 0;
    for k in 0..7 {
        let func = row.func(k);
        if func >= 37 || !matches!(func, 1..=24 | 36) {
            return;
        }
        let r = ctx.call(pair, func, row.set(k), row.stat(k), row.val(k), rolled);
        if k == 0 {
            rolled = r;
        }
    }
}

/// Roll and apply a property on the same item.
pub(crate) fn apply_property(t: &ItemTables, item: &mut Item, kind: u32, prop: Property, state: u16, flags: u32) {
    apply_property_pair(t, &mut Pair::Same(item), kind, prop, state, flags);
}

/// Roll on the last rune and attach the runeword stat list to the container.
pub(crate) fn apply_property_to(t: &ItemTables, target: &mut Item, source: &mut Item, kind: u32, prop: Property, state: u16, flags: u32) {
    apply_property_pair(t, &mut Pair::Split { target, source }, kind, prop, state, flags);
}

/// Apply properties from a magic affix (0), quality row (1), unique file index (3) or set item (4).
pub(crate) fn apply_affix_stats(t: &ItemTables, item: &mut Item, kind: u32, row: Option<&[u8]>) {
    match kind {
        0 | 1 => {
            let Some(row) = row else { return };
            let count = if kind == 0 { 3 } else { 2 };
            for k in 0..count {
                let prop = if kind == 0 { Property::at(row, 0x24 + 16 * k) } else { Property::at(row, 0x0C + 16 * k) };
                if prop.code < 0 {
                    return;
                }
                apply_property(t, item, kind, prop, 0, 0x40);
            }
        }
        3 => {
            let Some(unique) = usize::try_from(item.file_index).ok().and_then(|i| t.uniques.get(i)) else { return };
            let row = unique.row.clone();
            for k in 0..12 {
                apply_property(t, item, 3, Property::at(&row, 0x8C + 16 * k), 0, 0x40);
            }
        }
        4 => {
            let Some(set) = usize::try_from(item.file_index).ok().and_then(|i| t.sets.get(i)) else { return };
            let row = set.row.clone();
            for k in 0..9 {
                apply_property(t, item, 4, Property::at(&row, 0x88 + 16 * k), 0, 0x40);
            }
            const STATES: [u16; 7] = [0, 0, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9];
            const FLAGS: [u32; 7] = [0x40, 0x40, 0x2040, 0x2040, 0x2040, 0x2040, 0x2040];
            let add_func = row[0x87] != 0;
            for k in 0..10 {
                let idx = (k >> 1) + 2;
                let (state, flags) = if add_func { (STATES[idx], FLAGS[idx]) } else { (0, 0x40) };
                apply_property(t, item, 4, Property::at(&row, 0x118 + 16 * k), state, flags);
            }
        }
        _ => {}
    }
}

/// Apply gem or rune properties from the parent's weapon (0x30), helm (0x60) or shield (0x90)
/// block. Stop at a negative code or after three slots. Other fillers return false.
pub(crate) fn apply_gem_stats(t: &ItemTables, filler: &mut Item, gem_type: u8) -> bool {
    let kind = if t.is_a(filler.class_id, item_type::GEM) {
        2
    } else if t.is_rune(filler.class_id) {
        5
    } else {
        return false;
    };
    // Use the filler's gem table offset.
    let Some(row) = t.gem_offsets.get(&filler.class_id).and_then(|&g| t.gems.get(g)).cloned() else { return false };
    // Only the three application blocks are valid.
    let block = 0x30 + 0x30 * usize::from(gem_type.min(2));
    for k in 0..3 {
        let prop = Property::at(&row, block + 16 * k);
        if prop.code < 0 {
            break;
        }
        apply_property(t, filler, kind, prop, 0, 0x40);
    }
    true
}

/// Check whether the automatic modifier can apply.
fn can_apply_automod(t: &ItemTables, item: &Item, affix: &MagicAffix) -> bool {
    let Some(row) = t.item(item.class_id) else { return false };
    let type_row = t.item_type_row(item.item_type);
    if item.version < 100 && (row.stackable() || type_row.is_some_and(|r| r.throwable())) {
        return false;
    }
    if !row.has_inv() || max_sock_count(t, item) == 0 {
        let code = affix.property(0).code;
        if code >= 0 {
            match t.affix.properties.get(code as usize) {
                None => return false,
                Some(p) if p.stat(0) as i16 == 0xC2 => return false,
                _ => {}
            }
        }
    }
    for k in 0..5 {
        let e = affix.exclude_type(k);
        if e <= 0 {
            break;
        }
        if t.is_a(item.class_id, i32::from(e)) {
            return false;
        }
    }
    for k in 0..7 {
        let i = affix.include_type(k);
        if i <= 0 {
            break;
        }
        if t.is_a(item.class_id, i32::from(i)) {
            return true;
        }
    }
    false
}

/// Check existing prefixes and suffixes.
fn has_group(t: &ItemTables, item: &Item, group: i32) -> bool {
    for &id in &item.prefixes {
        let Some(line) = t.affix.magic_line(id) else { break };
        if line.group() == group {
            return true;
        }
    }
    for &id in &item.suffixes {
        let Some(line) = t.affix.magic_line(id) else { return false };
        if line.group() == group {
            return true;
        }
    }
    false
}

/// Roll a magic affix and return its one-based combined ID, or zero on failure.
#[allow(clippy::too_many_arguments)]
pub(crate) fn roll_magic_affix(t: &ItemTables, item: &mut Item, spawnable_only: bool, force: bool, apply: bool, prefix: bool, forced: i32, auto_group: i32) -> u16 {
    let a = &t.affix;
    if a.magic.is_empty() {
        return 0;
    }
    let (start, end) = if auto_group != 0 {
        (a.automagic_start, a.magic.len())
    } else if prefix {
        (a.prefix_start, a.automagic_start)
    } else {
        (0, a.prefix_start)
    };
    let draw = item.item_seed.draw();
    let Some(row) = t.item(item.class_id) else { return 0 };
    let qlvl = i32::from(row.level());
    if draw & 1 == 0 && !force {
        return 0;
    }
    let mut alvl = item.item_level.max(qlvl);
    let magic_lvl = i32::from(row.magic_lvl());
    if magic_lvl != 0 {
        alvl += magic_lvl;
    } else {
        let half = qlvl / 2;
        if alvl < 99 - half {
            alvl -= half;
        } else {
            alvl = alvl * 2 - half - (99 - half);
        }
    }
    alvl = if alvl > 1 { alvl.min(99) } else { 1 };
    let total = end.saturating_sub(start);
    if total == 0 {
        return 0;
    }
    let mut candidates: Vec<usize> = Vec::new();
    let mut sum: u32 = 0;
    for i in 0..total {
        let affix = &a.magic[start + i];
        if spawnable_only && !affix.spawnable() {
            continue;
        }
        if !(affix.version() < 100 || item.version > 99) {
            continue;
        }
        let forced_here = forced > 0 && forced - 1 == i as i32;
        if !forced_here && (affix.level() > alvl || affix.max_level() != 0 && affix.max_level() < alvl) {
            continue;
        }
        if !affix.rare() && matches!(item.quality, 6 | 8 | 9) {
            continue;
        }
        if !can_apply_automod(t, item, affix) {
            continue;
        }
        if auto_group != 0 && auto_group != affix.group() {
            continue;
        }
        if affix.frequency() == 0 {
            continue;
        }
        let cs = affix.class_specific();
        if cs != -1 && t.restricted_class(item.item_type).is_some_and(|class| class != cs as u8) {
            continue;
        }
        if has_group(t, item, affix.group()) {
            continue;
        }
        if forced_here {
            let index = start + i;
            if apply {
                let bytes = affix.0.clone();
                apply_affix_stats(t, item, 0, Some(&bytes));
            }
            return (index + 1) as u16;
        }
        if candidates.len() < 0x1FF {
            candidates.push(start + i);
        }
        let weight = if magic_lvl != 0 { u32::from(affix.frequency()).wrapping_mul(affix.level() as u32) } else { u32::from(affix.frequency()) };
        sum = sum.wrapping_add(weight);
    }
    if candidates.is_empty() {
        return 0;
    }
    let mut roll = item.item_seed.roll_offset(0, sum.wrapping_add(1));
    let mut chosen = *candidates.last().expect("candidate");
    for &index in &candidates {
        let affix = &a.magic[index];
        let weight = if magic_lvl != 0 { u32::from(affix.frequency()).wrapping_mul(affix.level() as u32) } else { u32::from(affix.frequency()) };
        roll = roll.wrapping_sub(weight as i32);
        if roll < 0 {
            chosen = index;
            break;
        }
    }
    if apply {
        let bytes = a.magic[chosen].0.clone();
        apply_affix_stats(t, item, 0, Some(&bytes));
    }
    (chosen + 1) as u16
}

/// Roll skill bonuses for the class selected by the item's staff modifier type.
pub(crate) fn staff_mod(t: &ItemTables, item: &mut Item, ctx: &GenContext) {
    let Some(row) = t.item_type_row(item.item_type) else { return };
    let Some(&first) = t.affix.class_skills.get(usize::from(row.staff_mods())).and_then(|ids| ids.first()) else { return };
    let level = ctx.item_level;
    if item.version == 0 {
        item.unported.push("ItemModifierRollStaffModSkills (version 0)");
        return;
    }
    let bonus = if ctx.flags & 0x20 != 0 { level } else { 0 };
    roll_staff_mod_skills(t, item, level, first, bonus);
}

/// Generate skill bonuses for the item.
fn roll_staff_mod_skills(t: &ItemTables, item: &mut Item, item_level: i32, base: i32, bonus: i32) {
    let mut ids: [u32; 3] = [u32::MAX; 3];
    let r = (item.item_seed.draw() % 100) as i32 + bonus;
    let count = if r > 0x5A {
        3
    } else if r > 0x46 {
        2
    } else {
        if r <= 0x1E && bonus == 0 {
            return;
        }
        1
    };
    let tier = if item_level <= 0x24 || item.version < 100 {
        if item_level > 0x18 {
            4
        } else if item_level > 0x12 {
            3
        } else if item_level > 0xB {
            2
        } else {
            1
        }
    } else {
        5
    };
    for slot in 0..count {
        let r = (item.item_seed.draw() % 100) as i32;
        let mut skill_tier = if r > 0x50 {
            tier + 1
        } else if r <= 0x1E {
            if r > 0xA { tier - 1 } else { tier - 2 }
        } else {
            tier
        };
        if skill_tier < 1 {
            skill_tier = 1;
        }
        if item.quality == 1 && skill_tier >= 4 {
            skill_tier = 4;
        }
        let mut layer = 0u32;
        for _ in 0..6 {
            let s = item.item_seed.draw();
            layer = s.wrapping_add(((skill_tier as u32).wrapping_sub(s / 5).wrapping_sub(1)).wrapping_mul(5)).wrapping_add(base as u32);
            let valid = match t.affix.skill(layer as i32) {
                None => true,
                Some(skill) => skill.itypea1 <= 0 || t.is_a(item.class_id, i32::from(skill.itypea1)),
            };
            if valid && !ids.contains(&layer) {
                ids[slot] = layer;
                break;
            }
        }
        let mut level = 1;
        if item.version < 100 || item.quality != 1 {
            let s = item.item_seed.draw();
            let r = (bonus / 2).wrapping_add((s % 100) as i32);
            level = if r >= 0x5A {
                3
            } else if r >= 0x3C {
                2
            } else {
                1
            };
        }
        list_mut(item, 0, 0x40).set(st::ITEM_SINGLESKILL, layer, level);
    }
}

/// Up to three forced prefixes and three forced suffixes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ForcedAffixes {
    pub(crate) prefix: [i32; 3],
    pub(crate) suffix: [i32; 3],
}

/// Roll a magic item's prefix and suffix.
pub(crate) fn roll_magic_prefix_suffix(t: &ItemTables, item: &mut Item, ctx: &GenContext, forced: ForcedAffixes) -> bool {
    let force_prefix = forced.prefix[0];
    let mut exclude = false;
    let mut prefix = 0;
    if force_prefix < 0 {
        exclude = true;
    } else {
        prefix = roll_magic_affix(t, item, true, force_prefix > 0, true, true, force_prefix, 0);
        item.prefixes[0] = prefix;
        if prefix == 0 {
            exclude = true;
        }
    }
    let mut suffix = 0;
    if exclude || forced.suffix[0] >= 0 {
        if forced.suffix[0] > 0 {
            exclude = true;
        }
        suffix = roll_magic_affix(t, item, true, exclude, true, false, forced.suffix[0], 0);
        item.suffixes[0] = suffix;
    }
    if prefix == 0 && suffix == 0 {
        return false;
    }
    item.flags &= !flag::IDENTIFIED;
    staff_mod(t, item, ctx);
    true
}

/// Force a magic affix for a charm.
pub(crate) fn roll_forced_magic_affix(t: &ItemTables, item: &mut Item, forced: ForcedAffixes) {
    let mut prefix = 0;
    let mut suffix = 0;
    let mut exclude = false;
    if forced.prefix[0] > 0 {
        prefix = roll_magic_affix(t, item, true, true, true, true, forced.prefix[0], 0);
        item.prefixes[0] = prefix;
    } else if forced.suffix[0] <= 0 {
        prefix = roll_magic_affix(t, item, true, false, true, true, forced.suffix[0], 0);
        item.prefixes[0] = prefix;
        if prefix == 0 {
            exclude = true;
        }
    }
    if forced.suffix[0] > 0 {
        suffix = roll_magic_affix(t, item, true, true, true, false, forced.suffix[0], 0);
        item.suffixes[0] = suffix;
    } else if forced.prefix[0] <= 0 {
        suffix = roll_magic_affix(t, item, true, exclude, true, false, forced.prefix[0], 0);
        item.suffixes[0] = suffix;
    }
    if prefix == 0 && suffix == 0 {
        // No eligible affix remains.
        item.unported.push("ItemRollForcedMagicAffix halt (no affix)");
    }
    item.flags &= !flag::IDENTIFIED;
}

/// Check affix eligibility for the base item.
fn can_apply_rare(t: &ItemTables, item: &Item, affix: &super::tables::RareAffix) -> bool {
    let Some(row) = t.item(item.class_id) else { return false };
    if item.version < 100 && (row.stackable() || t.item_type_row(item.item_type).is_some_and(|r| r.throwable())) {
        return false;
    }
    if affix.version() >= 100 && item.version < 100 {
        return false;
    }
    for k in 0..4 {
        let e = affix.exclude_type(k);
        if e <= 0 {
            break;
        }
        if t.is_a(item.class_id, i32::from(e)) {
            return false;
        }
    }
    for k in 0..7 {
        let i = affix.include_type(k);
        if i <= 0 {
            return false;
        }
        if t.is_a(item.class_id, i32::from(i)) {
            return true;
        }
    }
    false
}

/// Choose a rare name component and return its one-based combined ID, or zero.
fn rare_name(t: &ItemTables, item: &mut Item, prefix: bool) -> u16 {
    let a = &t.affix;
    if a.rare.is_empty() {
        return 0;
    }
    let range = if prefix { a.rare_prefix_start..a.rare.len() } else { 0..a.rare_prefix_start };
    let mut candidates = Vec::new();
    for index in range {
        if can_apply_rare(t, item, &a.rare[index]) && candidates.len() < 0x1FF {
            candidates.push(index);
        }
    }
    if candidates.is_empty() {
        return 0;
    }
    let r = item.item_seed.roll_offset(0, candidates.len() as u32);
    candidates.get(r as usize).map_or(0, |&i| (i + 1) as u16)
}

/// Select a rare name component for item formats 1 and later. Zero means no match.
pub(crate) fn select_magic_affix_versioned(t: &ItemTables, item: &mut Item, prefix: bool) -> u16 {
    rare_name(t, item, prefix)
}

/// Generate a rare item's name and modifiers.
pub(crate) fn generate_rare(t: &ItemTables, item: &mut Item, ctx: &GenContext, forced: ForcedAffixes) -> bool {
    if !t.item_type_row(item.item_type).is_some_and(|r| r.rare()) {
        return false;
    }
    let prefix_name = rare_name(t, item, true);
    let suffix_name = rare_name(t, item, false);
    if prefix_name == 0 || suffix_name == 0 {
        return false;
    }
    item.rare_prefix = prefix_name;
    item.rare_suffix = suffix_name;
    const COUNTS: [i32; 8] = [3, 4, 4, 5, 5, 5, 6, 6];
    let count = if item.item_type == itype::JEWEL {
        item.item_seed.roll_offset(3, 2)
    } else {
        COUNTS[(item.item_seed.draw() & 7) as usize]
    };
    if count <= 0 {
        return false;
    }
    let (mut prefixes, mut suffixes, mut prefix_slot) = (0usize, 0usize, 0usize);
    let (mut prefix_done, mut suffix_done) = (false, false);
    let mut n = 0;
    while n < count {
        let mut suffix_roll = false;
        if !prefix_done {
            if !suffix_done {
                let d = item.item_seed.draw();
                prefix_slot = prefixes;
                suffix_roll = d & 1 != 0;
            }
        } else if suffix_done {
            break;
        } else {
            suffix_roll = true;
        }
        if suffix_roll {
            assert!(suffixes < 3, "ItemModifierGenerateRareAffixes halts at a fourth suffix");
            let id = roll_magic_affix(t, item, true, true, false, false, forced.suffix[suffixes], 0);
            if id > 0 {
                item.suffixes[suffixes] = id;
                suffixes += 1;
                if suffixes >= 3 {
                    suffix_done = true;
                }
            } else {
                suffix_done = true;
                n -= 1;
            }
        } else {
            assert!(prefix_slot < 3, "ItemModifierGenerateRareAffixes halts at a fourth prefix");
            let id = roll_magic_affix(t, item, true, true, false, true, forced.prefix[prefix_slot], 0);
            if id > 0 {
                item.prefixes[prefix_slot] = id;
                prefix_slot += 1;
                prefixes = prefix_slot;
                if prefix_slot >= 3 {
                    prefix_done = true;
                }
            } else {
                prefix_done = true;
                n -= 1;
            }
        }
        n += 1;
    }
    if prefix_slot == 0 && suffixes == 0 {
        return false;
    }
    item.flags &= !flag::IDENTIFIED;
    for k in 0..3 {
        if let Some(line) = t.affix.magic_line(item.prefixes[k]) {
            let bytes = line.0.clone();
            apply_affix_stats(t, item, 0, Some(&bytes));
        }
        if let Some(line) = t.affix.magic_line(item.suffixes[k]) {
            let bytes = line.0.clone();
            apply_affix_stats(t, item, 0, Some(&bytes));
        }
    }
    staff_mod(t, item, ctx);
    true
}

/// Roll the random affixes of a crafted item.
pub(crate) fn generate_crafted(t: &ItemTables, item: &mut Item, ctx: &GenContext, forced: ForcedAffixes) -> bool {
    let prefix_name = rare_name(t, item, true);
    let suffix_name = rare_name(t, item, false);
    if prefix_name == 0 || suffix_name == 0 {
        return false;
    }
    item.rare_prefix = prefix_name;
    item.rare_suffix = suffix_name;
    let mut min_rolls = 1u32;
    if ctx.item_level > 0x1E {
        min_rolls = 2;
    }
    if ctx.item_level > 0x32 {
        min_rolls = 3;
    }
    if ctx.item_level > 0x46 {
        min_rolls = 4;
    }
    let mut remaining = (item.item_seed.draw() % 5).max(min_rolls);
    let (mut prefix_slot, mut suffix_slot) = (0usize, 0usize);
    while remaining > 0 {
        let d = item.item_seed.draw();
        if prefix_slot == 3 || (suffix_slot != 3 && d & 1 != 0) {
            let mut placed = false;
            for _ in 0..=0xFA {
                let candidate = roll_magic_affix(t, item, true, true, false, false, forced.suffix[suffix_slot], 0);
                let cand_group = t.affix.magic_line(candidate).map(|l| l.group());
                let dup = (0..3).any(|slot| {
                    let existing = item.suffixes[slot];
                    t.affix.magic_line(existing).is_some_and(|line| candidate == existing || cand_group == Some(line.group()))
                });
                if !dup {
                    item.suffixes[suffix_slot] = candidate;
                    suffix_slot += 1;
                    placed = true;
                    break;
                }
            }
            if !placed {
                item.suffixes[suffix_slot] = 0;
            }
        } else {
            let mut placed = false;
            for _ in 0..=0xFA {
                let candidate = roll_magic_affix(t, item, true, true, false, true, forced.prefix[prefix_slot], 0);
                let cand_group = t.affix.magic_line(candidate).map(|l| l.group());
                let dup = (0..3).any(|slot| {
                    let existing = item.prefixes[slot];
                    t.affix.magic_line(existing).is_some_and(|line| candidate == existing || cand_group == Some(line.group()))
                });
                if !dup {
                    item.prefixes[prefix_slot] = candidate;
                    prefix_slot += 1;
                    placed = true;
                    break;
                }
            }
            if !placed {
                item.prefixes[prefix_slot] = 0;
            }
        }
        remaining -= 1;
    }
    item.flags &= !flag::IDENTIFIED;
    for k in 0..3 {
        if let Some(line) = t.affix.magic_line(item.prefixes[k]) {
            let bytes = line.0.clone();
            apply_affix_stats(t, item, 0, Some(&bytes));
        }
        if let Some(line) = t.affix.magic_line(item.suffixes[k]) {
            let bytes = line.0.clone();
            apply_affix_stats(t, item, 0, Some(&bytes));
        }
    }
    staff_mod(t, item, ctx);
    true
}

/// Roll a unique item. The optional bitmask tracks which uniques have already dropped this game.
pub(crate) fn roll_unique(t: &ItemTables, item: &mut Item, ctx: &GenContext, spawned: Option<&mut [u32]>) -> bool {
    let Some(row) = t.item(item.class_id).cloned() else { return false };
    let mut candidates: Vec<(usize, u32)> = Vec::new();
    let mut total: u32 = 0;
    let mut chosen: i64 = -1;
    for (index, unique) in t.uniques.iter().enumerate() {
        let r = &unique.row;
        let version = super::tables::u16_at(r, 0x24);
        if row.code() != unique.code || (version >= 100 && item.version < 100) {
            continue;
        }
        let spawnable = r[0x2C] & 1 != 0;
        let ladder_only = r[0x2C] & 8 != 0;
        let eligible = t.native_drops.as_ref().map_or(
            spawnable && !(ctx.closed_non_ladder && ladder_only),
            |rules| rules.uniques[index].allows_named(ctx, index, spawnable),
        );
        if !eligible {
            continue;
        }
        if i32::from(super::tables::i16_at(r, 0x34)) > item.item_level {
            continue;
        }
        if ctx.file_index > 0 && (ctx.file_index - 1) as usize == index {
            chosen = index as i64;
        }
        candidates.push((index, total));
        // In native rows the following word holds the carry group.
        let weight = if t.native_drops.is_some() {
            u32::from(super::tables::u16_at(r, 0x30).max(1))
        } else {
            super::tables::i32_at(r, 0x30).max(1) as u32
        };
        total = total.wrapping_add(weight);
    }
    if candidates.is_empty() {
        if row.unique() && (t.native_drops.is_none() || ctx.file_index <= 0) {
            return true;
        }
        item.file_index = -1;
        return false;
    }
    if chosen < 0 {
        let roll = item.item_seed.roll_offset(0, total);
        let mut w = 1;
        while w < candidates.len() {
            if roll < candidates[w].1 as i32 {
                break;
            }
            w += 1;
        }
        chosen = candidates[w - 1].0 as i64;
    }
    let chosen = chosen as usize;
    let allowed = match &spawned {
        None => true,
        Some(bits) => row.quest() || (chosen <= 0x1000 && bits[chosen >> 5] & (1 << (chosen & 31)) == 0),
    };
    if allowed {
        let Some(unique) = t.uniques.get(chosen) else { return false };
        if unique.code != row.code() {
            return false;
        }
        item.file_index = chosen as i32;
        if mark_unique_dropped(&row, unique, chosen, spawned) {
            item.flags &= !flag::IDENTIFIED;
            apply_affix_stats(t, item, 3, None);
            return true;
        }
    }
    item.file_index = -1;
    false
}

/// Record a unique drop for subsequent rolls.
fn mark_unique_dropped(row: &super::tables::ItemRow, unique: &super::tables::NamedItem, index: usize, spawned: Option<&mut [u32]>) -> bool {
    if unique.row[0x2C] & 2 != 0 {
        return true;
    }
    let Some(bits) = spawned else { return true };
    if !row.quest() && index <= 0x1000 && bits[index >> 5] & (1 << (index & 31)) != 0 {
        return false;
    }
    if index > 0x1000 {
        return false;
    }
    bits[index >> 5] |= 1 << (index & 31);
    true
}

/// Select a set item, honoring the requested file index.
pub(crate) fn generate_set(t: &ItemTables, item: &mut Item, ctx: &GenContext) -> bool {
    let Some(row) = t.item(item.class_id) else { return false };
    let code = row.code();
    let mut candidates: Vec<(usize, i32)> = Vec::new();
    let mut total = 0i32;
    let mut forced: i64 = -1;
    for (index, set) in t.sets.iter().enumerate() {
        if code != set.code {
            continue;
        }
        let r = &set.row;
        let version = if let Some(rules) = &t.native_drops {
            if !rules.sets[index].allows_named(ctx, index, r[0x24] != 0) {
                continue;
            }
            let Some(def) = t.set_defs.get(usize::from(super::tables::u16_at(r, 0x2C))) else { continue };
            def.version
        } else {
            super::tables::u16_at(r, 0x22)
        };
        if !((version < 100 || item.version >= 100)
            && i32::from(super::tables::i16_at(r, 0x30)) <= item.item_level
            && (super::tables::i16_at(r, 0x2C) != 0x1D || ctx.flags & flag::RELOAD != 0))
        {
            continue;
        }
        if ctx.file_index > 0 && (ctx.file_index - 1) as usize == index {
            forced = index as i64;
        }
        let mut weight = super::tables::i32_at(r, 0x34);
        if weight == 0 {
            weight = 1;
        }
        total = total.wrapping_add(weight);
        candidates.push((index, weight));
    }
    let chosen = if forced >= 0 {
        forced as usize
    } else {
        if total == 0 {
            return false;
        }
        let mut roll = item.item_seed.draw_below(total) as i32;
        let mut pick = None;
        for &(index, weight) in &candidates {
            if roll < weight {
                pick = Some(index);
                break;
            }
            roll -= weight;
        }
        let Some(pick) = pick else { return false };
        pick
    };
    item.file_index = chosen as i32;
    item.flags &= !flag::IDENTIFIED;
    apply_affix_stats(t, item, 4, None);
    true
}

/// Check the repair type against the item.
fn matches_repair_type(t: &ItemTables, item: &Item, modes: &[u8]) -> bool {
    let ty = item.item_type;
    if modes[1] != 0
        && t.is_a(item.class_id, item_type::WEAPON)
        && ![itype::STAFF, itype::BOW, itype::CROSSBOW, itype::SCEPTER, itype::WAND].contains(&ty)
    {
        return true;
    }
    if modes[0] != 0 && t.is_a(item.class_id, item_type::ANY_ARMOR) && ![itype::SHIELD, itype::BOOTS, itype::GLOVES, itype::BELT].contains(&ty) {
        return true;
    }
    let table = [
        (modes[2], itype::SHIELD),
        (modes[3], itype::SCEPTER),
        (modes[4], itype::WAND),
        (modes[5], itype::STAFF),
        (modes[6], itype::BOW),
        (modes[6], itype::CROSSBOW),
        (modes[7], itype::BOOTS),
        (modes[8], itype::GLOVES),
        (modes[9], itype::BELT),
    ];
    table.iter().any(|&(mode, t)| t == ty && mode != 0)
}

/// Generate superior quality bonuses.
pub(crate) fn generate_superior(t: &ItemTables, item: &mut Item, ctx: &GenContext) -> bool {
    let Some(row) = t.item(item.class_id) else { return false };
    let mut size = t.affix.quality_items.len() as i32;
    if t.item_type_row(item.item_type).is_some_and(|r| r.throwable()) || row.no_durability() {
        size = 4;
    }
    let mut visited = vec![false; (size.max(0) as usize).max(12)];
    loop {
        let index = loop {
            let i = item.item_seed.draw_below(size) as usize;
            if !visited[i] {
                break i;
            }
        };
        let Some(quality_row) = t.affix.quality_items.get(index).cloned() else { break };
        if matches_repair_type(t, item, &quality_row) {
            item.file_index = index as i32;
            apply_affix_stats(t, item, 1, Some(&quality_row));
            staff_mod(t, item, ctx);
            return true;
        }
        visited[index] = true;
        if size <= 0 {
            break;
        }
        if visited[..size as usize].iter().all(|&v| v) {
            return false;
        }
    }
    false
}

/// Apply low-quality penalties for item formats 1 and later.
pub(crate) fn apply_crude(t: &ItemTables, item: &mut Item, ctx: &GenContext) -> bool {
    let Some(row) = t.item(item.class_id).cloned() else { return false };
    item.file_index = item.item_seed.draw_below(t.affix.low_quality_count as i32) as i32;
    if has_durability(t, item) {
        let third = (i32::from(row.durability()) * 0x21 / 100).max(1);
        let half = (third as u32) >> 1;
        let mut current = item.seed.draw_below(half as i32).wrapping_add(half) as i32;
        if current == 0 {
            current = 1;
        }
        item.set(stat::DURABILITY, current);
        item.set(stat::MAXDURABILITY, third);
    }
    let scaled = |v: i32, min: i32| -> i32 { (v * 0x4B / 100).max(min) };
    let ok = if t.is_a(item.class_id, item_type::WEAPON) {
        item.set(stat::MAXDAMAGE, scaled(item.stat(stat::MAXDAMAGE), 2));
        item.set(stat::MINDAMAGE, scaled(item.stat(stat::MINDAMAGE), 1));
        item.set(stat::SECONDARY_MAXDAMAGE, scaled(item.stat(stat::SECONDARY_MAXDAMAGE), 2));
        item.set(stat::SECONDARY_MINDAMAGE, scaled(item.stat(stat::SECONDARY_MINDAMAGE), 1));
        if t.item_type_row(item.item_type).is_some_and(|r| r.throwable()) {
            // Keep throw damage at least 2 for the minimum and 1 for the maximum.
            item.set(stat::ITEM_THROW_MINDAMAGE, scaled(item.stat(stat::ITEM_THROW_MINDAMAGE), 2));
            item.set(stat::ITEM_THROW_MAXDAMAGE, scaled(item.stat(stat::ITEM_THROW_MAXDAMAGE), 1));
        }
        true
    } else if t.is_a(item.class_id, item_type::ANY_ARMOR) {
        let ac = item.stat(stat::ARMORCLASS) * 0x4B / 100;
        item.set(stat::ARMORCLASS, if ac <= 0 { 1 } else { ac });
        true
    } else {
        false
    };
    staff_mod(t, item, ctx);
    ok
}

/// Find the book row for a scroll or tome.
pub(crate) fn scroll_book_index(t: &ItemTables, item: &Item, scroll: bool) -> i32 {
    let code = item.code;
    let books = &t.affix.books;
    books.iter().position(|&(s, b)| if scroll { s == code } else { b == code }).map_or(books.len() as i32, |i| i as i32)
}

/// Roll the automatic prefix from the base item's group.
pub(crate) fn roll_auto_prefix(t: &ItemTables, item: &mut Item, group: i32) {
    let id = roll_magic_affix(t, item, false, true, false, true, 0, group);
    if id > 0 {
        item.auto_magic = id;
        if let Some(line) = t.affix.magic_line(id) {
            let bytes = line.0.clone();
            apply_affix_stats(t, item, 0, Some(&bytes));
        }
    }
}

/// Clear all magic affix slots.
pub(crate) fn clear_affixes(item: &mut Item) {
    item.prefixes = [0; 3];
    item.suffixes = [0; 3];
    item.rare_prefix = 0;
    item.rare_suffix = 0;
    item.file_index = -1;
}

/// `quality` constants shared with the generator.
pub(crate) const _QUALITY_RARE: i32 = quality::RARE;
