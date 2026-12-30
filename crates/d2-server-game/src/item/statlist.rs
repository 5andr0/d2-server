//! Extended stat lists keep base and full values plus active and inactive child chains. Changes
//! propagate to parents through ItemStatCost dependencies and operations 1 through 9, 11 and 13.
//! Save tracking and expiration callbacks are outside this calculation.

use std::collections::BTreeMap;

/// Stat list flags.
pub(crate) mod lflag {
    /// Extended lists have full values and child chains.
    pub(crate) const EX: u32 = 0x8000_0000;
    /// Inactive lists exclude damage-related stats from the parent.
    pub(crate) const NO_CALC_BONUS: u32 = 0x4000_0000;
    /// The full array holds a stat with an op 4/5 dependency.
    pub(crate) const OP45: u32 = 0x2000_0000;
    /// The list sits on the inactive chain and propagates nothing.
    pub(crate) const INACTIVE: u32 = 0x2000;
}

/// Unit types used in stat formulas.
pub(crate) mod unit_type {
    pub(crate) const PLAYER: u8 = 0;
    pub(crate) const MONSTER: u8 = 1;
    pub(crate) const ITEM: u8 = 4;
}

/// Damage-related flag in byte 0, bit 2.
const DAMAGE_RELATED: u32 = 1 << 2;
/// Minimum accumulation flag in byte 1, bit 2.
const FMIN: u32 = 1 << 10;

/// Dependency between a stat and a formula.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OpRelation {
    pub(crate) op_base: u16,
    pub(crate) source_stat: u16,
    pub(crate) source_op: u8,
    pub(crate) source_param: u8,
}

/// The ItemStatCost columns the stat lists read, with the loader's derived op metadata.
#[derive(Clone, Debug)]
pub(crate) struct StatCost {
    /// Stat flags at offset 0x04 including derived operation bits.
    pub(crate) flags: u32,
    pub(crate) val_shift: u8,
    pub(crate) minaccr: i32,
    pub(crate) keep_zero: bool,
    pub(crate) op: u8,
    pub(crate) op_param: u8,
    pub(crate) op_base: u16,
    pub(crate) op_stat: [u16; 3],
    pub(crate) has_op_base_deps: bool,
    pub(crate) referenced_by_op_stat: bool,
    pub(crate) has_op45: bool,
    pub(crate) dependents: [u16; 64],
    pub(crate) relations: [OpRelation; 16],
    /// `maxstat` (0x32): the stat a direct stat is capped by.
    pub(crate) maxstat: u16,
}

impl StatCost {
    fn damage_related(&self) -> bool {
        self.flags & DAMAGE_RELATED != 0
    }

    /// The `fmin` floor of a base value read from a player or monster extended list: a value
    /// below `minaccr` reads as `minaccr << valshift`.
    pub(crate) fn min_accr_floor(&self, value: i32) -> i32 {
        if self.flags & FMIN != 0 && value < self.minaccr { self.minaccr.wrapping_shl(u32::from(self.val_shift) & 31) } else { value }
    }
}

fn u16_at(r: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([r[at], r[at + 1]])
}

/// Decode compiled rows before deriving operation relationships.
pub(crate) fn build_stat_costs(rows: &[Vec<u8>]) -> Vec<StatCost> {
    let n = rows.len();
    let mut out: Vec<StatCost> = rows
        .iter()
        .map(|r| StatCost {
            flags: u32::from_le_bytes(r[4..8].try_into().expect("4 bytes")),
            val_shift: r[0x18],
            minaccr: i32::from_le_bytes(r[0x2C..0x30].try_into().expect("4 bytes")),
            keep_zero: r[0x50] != 0,
            op: r[0x54],
            op_param: r[0x55],
            op_base: u16_at(r, 0x56),
            op_stat: [u16_at(r, 0x58), u16_at(r, 0x5A), u16_at(r, 0x5C)],
            has_op_base_deps: r[0x51] != 0,
            referenced_by_op_stat: r[0x52] != 0,
            has_op45: r[0x53] != 0,
            dependents: [0xFFFF; 64],
            maxstat: u16_at(r, 0x32),
            relations: std::array::from_fn(|k| {
                let at = 0xDE + 6 * k;
                OpRelation { op_base: u16_at(r, at), source_stat: u16_at(r, at + 2), source_op: r[at + 4], source_param: r[at + 5] }
            }),
        })
        .collect();
    for stat in 0..n {
        let (op, op_base, op_param, op_stat) = (out[stat].op, out[stat].op_base, out[stat].op_param, out[stat].op_stat);
        if !(op > 0 && op < 14) {
            out[stat].op = 0;
            continue;
        }
        if usize::from(op_base) < n {
            let base = &mut out[usize::from(op_base)];
            base.has_op_base_deps = true;
            if let Some(slot) = base.dependents.iter().position(|&d| usize::from(d) >= n) {
                base.dependents[slot] = stat as u16;
            }
            if op == 4 || op == 5 {
                out[stat].has_op45 = true;
            }
        }
        for &target in &op_stat {
            let target = usize::from(target);
            if target >= n {
                break;
            }
            out[stat].has_op_base_deps = true;
            let Some(slot) = out[target].relations.iter().position(|r| r.source_op == 0) else { continue };
            out[target].relations[slot] = OpRelation { op_base, source_stat: stat as u16, source_op: op, source_param: op_param };
            out[target].referenced_by_op_stat = true;
            if stat == 7 || target == 7 {
                out[stat].flags |= (1 << 6) | (1 << 5);
            } else if stat == 9 || target == 9 {
                out[stat].flags |= (1 << 7) | (1 << 5);
            } else if stat == 11 || target == 11 {
                out[stat].flags |= (1 << 8) | (1 << 5);
            }
        }
    }
    out
}

/// One `op` contribution of `source` to a unit stat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DerivedLink {
    pub(crate) source: u32,
    pub(crate) op: u8,
    pub(crate) param: u8,
    pub(crate) op_base: u16,
    pub(crate) base_shift: u8,
}

/// The `op` formulas that state lists on a unit evaluate, keyed by target stat.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StateOps {
    targets: BTreeMap<u32, Vec<DerivedLink>>,
}

impl StateOps {
    pub(crate) fn new(costs: &[StatCost]) -> Self {
        let mut targets: BTreeMap<u32, Vec<DerivedLink>> = BTreeMap::new();
        for (source, cost) in costs.iter().enumerate() {
            // Time ops need an act clock, op 13 applies to item owners only.
            if !matches!(cost.op, 1..=5 | 8 | 9 | 11) {
                continue;
            }
            let base_shift = costs.get(usize::from(cost.op_base)).map_or(0, |c| c.val_shift);
            let link = DerivedLink { source: source as u32, op: cost.op, param: cost.op_param, op_base: cost.op_base, base_shift };
            for &target in cost.op_stat.iter().take_while(|&&t| usize::from(t) < costs.len()) {
                targets.entry(u32::from(target)).or_default().push(link);
            }
        }
        Self { targets }
    }

    pub(crate) fn links(&self, target: u32) -> &[DerivedLink] {
        self.targets.get(&target).map_or(&[], Vec::as_slice)
    }

    /// Stats that receive a percentage of their direct total.
    pub(crate) fn percent_targets(&self) -> impl Iterator<Item = u32> + '_ {
        self.targets.iter().filter(|(_, links)| links.iter().any(|l| matches!(l.op, 1 | 11))).map(|(&target, _)| target)
    }
}

/// Whether another stat's formula reads `stat` as its `op_base`, so an item graph needs its value.
pub(crate) fn is_formula_base(costs: &[StatCost], stat: usize) -> bool {
    costs.get(stat).is_some_and(|cost| {
        cost.dependents.iter().take_while(|&&d| usize::from(d) < costs.len()).any(|&d| matches!(costs[usize::from(d)].op, 2..=5))
    })
}

/// Unit identified as a list owner or attachment target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnitRef {
    pub(crate) kind: u8,
    pub(crate) guid: u32,
    pub(crate) class_id: i32,
}

/// Base or extended stat list.
#[derive(Clone, Debug, Default)]
pub(crate) struct List {
    pub(crate) flags: u32,
    pub(crate) state: u16,
    pub(crate) owner_type: u8,
    pub(crate) owner_guid: u32,
    pub(crate) base: BTreeMap<u32, i32>,
    /// Full values for an extended list.
    pub(crate) full: BTreeMap<u32, i32>,
    /// Owner of an extended list.
    pub(crate) owner: Option<UnitRef>,
    pub(crate) attached: Option<UnitRef>,
    pub(crate) parent: Option<usize>,
    pub(crate) prev: Option<usize>,
    pub(crate) next: Option<usize>,
    pub(crate) active_head: Option<usize>,
    pub(crate) inactive_head: Option<usize>,
}

impl List {
    pub(crate) fn ex(&self) -> bool {
        self.flags & lflag::EX != 0
    }
    /// Select the effective values for this list.
    fn effective(&self) -> &BTreeMap<u32, i32> {
        if self.ex() { &self.full } else { &self.base }
    }
}

/// The game-side inputs of the op formulas.
#[derive(Clone, Debug, Default)]
pub(crate) struct Env {
    /// Life and stamina per vitality and mana per energy by class.
    pub(crate) charstats: Vec<(u8, u8, u8)>,
    /// Act clock as `(period, base_time)`. Without an act, operations 6 and 7 add nothing.
    pub(crate) time: Option<(i32, i32)>,
    /// State-list (flat + derived) contributions added to `op_base` lookups for ops 2–5 only,
    /// without altering the unit's base stats for percentage ops or equipment bonuses.
    pub(crate) state_base: BTreeMap<u32, i32>,
}

impl Env {
    fn state_base_value(&self, op_base: u16) -> i32 {
        self.state_base.get(&u32::from(op_base)).copied().unwrap_or(0)
    }
}

/// The stat lists of one set of units.
#[derive(Clone, Debug, Default)]
pub(crate) struct Graph {
    pub(crate) lists: Vec<List>,
    /// Root stat list for each unit.
    pub(crate) roots: Vec<(UnitRef, usize)>,
    pub(crate) env: Env,
}

/// `(stat << 16) | layer`.
pub(crate) fn key(stat: u32, layer: u32) -> u32 {
    (stat << 16).wrapping_add(layer & 0xFFFF)
}

/// Adjust the value for the current time of day.
pub(crate) fn by_time_adjustment(packed: i32, time_of_day: i32) -> i32 {
    let max = ((packed >> 12) & 0x3FF) - 0x100;
    let min = ((packed >> 2) & 0x3FF) - 0x100;
    let mut delta = time_of_day.wrapping_add((packed & 3).wrapping_mul(-0x5A));
    if delta < 0 {
        delta = delta.wrapping_neg();
    }
    let mut factor = (delta + 7) / 0xF * 0xF;
    if factor <= 0 {
        factor = 0;
    }
    if factor >= 0x167 {
        factor = 0x167;
    } else if factor <= 0xB4 {
        return max - (max - min).wrapping_mul(factor) / 0xB4;
    }
    factor = 0x168 - factor;
    max - (max - min).wrapping_mul(factor) / 0xB4
}

impl Graph {
    pub(crate) fn new(env: Env) -> Self {
        Self { lists: Vec::new(), roots: Vec::new(), env }
    }

    /// Look up the unit's root list.
    pub(crate) fn root(&self, unit: UnitRef) -> Option<usize> {
        self.roots.iter().find(|(u, _)| u.kind == unit.kind && u.guid == unit.guid).map(|&(_, l)| l)
    }

    /// Allocate an extended list for a unit.
    pub(crate) fn alloc_ex(&mut self, unit: UnitRef, flags: u32) -> usize {
        let id = self.lists.len();
        self.lists.push(List {
            flags: (flags & 1) | lflag::EX,
            owner_type: unit.kind,
            owner_guid: unit.guid,
            owner: Some(unit),
            ..List::default()
        });
        self.roots.retain(|(u, _)| !(u.kind == unit.kind && u.guid == unit.guid));
        self.roots.push((unit, id));
        id
    }

    /// Allocate a list with owner type and ID.
    pub(crate) fn alloc(&mut self, flags: u32, owner_type: u8, owner_guid: u32) -> usize {
        self.lists.push(List { flags, owner_type, owner_guid, ..List::default() });
        self.lists.len() - 1
    }

    fn unit_type(u: Option<UnitRef>) -> Option<u8> {
        u.map(|u| u.kind)
    }

    /// Read a stat by its packed key.
    fn value_by_key(&self, costs: &[StatCost], list: usize, k: u32, with_cost: bool) -> i32 {
        let l = &self.lists[list];
        let Some(&v) = l.effective().get(&k) else { return 0 };
        let cost = if with_cost { costs.get((k >> 16) as usize) } else { None };
        if let Some(c) = cost
            && c.flags & FMIN != 0
            && l.ex()
            && matches!(Self::unit_type(l.owner), Some(unit_type::PLAYER | unit_type::MONSTER))
            && v < c.minaccr
        {
            return c.minaccr.wrapping_shl(u32::from(c.val_shift) & 31);
        }
        v
    }

    /// Apply the minimum accumulation bound to a base stat.
    fn base_by_key(&self, costs: &[StatCost], list: usize, k: u32) -> i32 {
        let l = &self.lists[list];
        let Some(&v) = l.base.get(&k) else { return 0 };
        match costs.get((k >> 16) as usize) {
            Some(c) if l.ex() && matches!(Self::unit_type(l.owner), Some(unit_type::PLAYER | unit_type::MONSTER)) => c.min_accr_floor(v),
            _ => v,
        }
    }

    /// Read from the base array.
    pub(crate) fn base_stat(&self, costs: &[StatCost], list: usize, stat: u32, layer: u32) -> i32 {
        if (stat as usize) >= costs.len() {
            return 0;
        }
        self.base_by_key(costs, list, key(stat, layer))
    }

    /// Return nonzero bonuses by packed key as full minus base.
    pub(crate) fn bonuses(&self, costs: &[StatCost], list: usize) -> BTreeMap<u32, i32> {
        let l = &self.lists[list];
        let mut keys: Vec<u32> = l.full.keys().chain(l.base.keys()).copied().collect();
        keys.sort_unstable();
        keys.dedup();
        keys.into_iter()
            .filter_map(|k| {
                if ((k >> 16) as usize) >= costs.len() {
                    return None;
                }
                let v = self.value_by_key(costs, list, k, true).wrapping_sub(self.base_by_key(costs, list, k));
                (v != 0).then_some((k, v))
            })
            .collect()
    }

    /// Read the current stat value.
    pub(crate) fn current_stat(&self, costs: &[StatCost], unit: UnitRef, stat: u32) -> i32 {
        match self.root(unit) {
            Some(l) if (stat as usize) < costs.len() => self.value_by_key(costs, l, key(stat, 0), true),
            _ => 0,
        }
    }

    /// Read the unit stat.
    fn unit_base_stat(&self, costs: &[StatCost], unit: UnitRef, stat: u32) -> i32 {
        match self.root(unit) {
            Some(l) if (stat as usize) < costs.len() => self.base_by_key(costs, l, key(stat, 0)),
            _ => 0,
        }
    }

    /// Combine child contributions to a stat.
    fn full_from_children(&self, list: usize, k: u32, cost: &StatCost) -> i32 {
        let l = &self.lists[list];
        let mut total = l.base.get(&k).copied().unwrap_or(0);
        if !l.ex() {
            return total;
        }
        let mut child = l.active_head;
        while let Some(c) = child {
            let cl = &self.lists[c];
            if !cost.damage_related() || cl.flags & lflag::NO_CALC_BONUS == 0 {
                total = total.wrapping_add(cl.effective().get(&k).copied().unwrap_or(0));
            }
            child = cl.prev;
        }
        total
    }

    /// Direct contributions before percentage, attribute and level formulas.
    pub(crate) fn flat_bonus(&self, costs: &[StatCost], list: usize, stat: u32) -> i32 {
        let Some(cost) = costs.get(stat as usize) else { return 0 };
        let k = key(stat, 0);
        self.full_from_children(list, k, cost).wrapping_sub(self.lists[list].base.get(&k).copied().unwrap_or(0))
    }

    /// Apply the stat's formula relationships.
    pub(crate) fn combined(&self, costs: &[StatCost], list: usize, k: u32) -> i32 {
        let stat = k >> 16;
        let Some(cost) = costs.get(stat as usize) else { return 0 };
        let mut total = self.full_from_children(list, k, cost);
        if !cost.referenced_by_op_stat {
            return total;
        }
        let l = &self.lists[list];
        let mut owner_stat = total;
        for rel in &cost.relations {
            if rel.source_op == 0 {
                return total;
            }
            let source = u32::from(rel.source_stat) << 16;
            // The op base stat scaled by its valshift, for ops 2-5.
            let scaled = |base: i32, base_stat: u16| -> i32 {
                let shift = costs.get(usize::from(base_stat)).map_or(0, |c| u32::from(c.val_shift));
                base >> (shift & 31)
            };
            match rel.source_op {
                1 | 13 => {
                    let Some(owner) = l.owner else { continue };
                    if rel.source_op == 13 && owner.kind != unit_type::ITEM {
                        continue;
                    }
                    if owner.kind == unit_type::ITEM {
                        owner_stat = self.unit_base_stat(costs, owner, stat);
                    }
                    if owner_stat != 0 {
                        let v = self.combined(costs, list, source);
                        if v != 0 {
                            total = total.wrapping_add(super::affix::apply_percent(owner_stat, v, 100));
                        }
                    }
                }
                2 | 3 | 4 | 5 => {
                    let base_value = if rel.source_op <= 3 {
                        if !matches!(l.owner_type, unit_type::PLAYER | unit_type::MONSTER) || rel.op_base == 0xFFFF {
                            continue;
                        }
                        if usize::from(rel.op_base) >= costs.len() {
                            continue;
                        }
                        self.value_by_key(costs, list, u32::from(rel.op_base) << 16, false)
                            .wrapping_add(self.env.state_base_value(rel.op_base))
                    } else {
                        let Some(att) = l.attached else { continue };
                        if !matches!(att.kind, unit_type::PLAYER | unit_type::MONSTER) || rel.op_base == 0xFFFF {
                            continue;
                        }
                        if usize::from(rel.op_base) >= costs.len() {
                            continue;
                        }
                        self.current_stat(costs, att, u32::from(rel.op_base))
                            .wrapping_add(self.env.state_base_value(rel.op_base))
                    };
                    let base_value = scaled(base_value, rel.op_base);
                    if base_value > 0 {
                        let v = self.combined(costs, list, source);
                        if v != 0 {
                            let part = v.wrapping_mul(base_value) >> (u32::from(rel.source_param) & 31);
                            if rel.source_op % 2 == 0 {
                                total = total.wrapping_add(part);
                            } else {
                                total = total.wrapping_add(super::affix::apply_percent(owner_stat, part, 100));
                            }
                        }
                    }
                }
                6 | 7 => {
                    let (Some(_), Some((_, base_time))) = (l.owner, self.env.time) else { continue };
                    let v = self.combined(costs, list, source);
                    if v == 0 {
                        continue;
                    }
                    let adj = by_time_adjustment(v, base_time);
                    if rel.source_op == 6 {
                        total = total.wrapping_add(adj);
                    } else {
                        total = total.wrapping_add(super::affix::apply_percent(total, adj, 100));
                    }
                }
                8 | 9 => {
                    let Some(owner) = l.owner.filter(|o| o.kind == unit_type::PLAYER) else { continue };
                    let Some(&(life, stamina, mana)) = usize::try_from(owner.class_id).ok().and_then(|c| self.env.charstats.get(c)) else {
                        continue;
                    };
                    // The rate per point (quarter points) times the points the source stat
                    // gains over its base value, in 1/256.
                    let base = l.base.get(&source).copied().unwrap_or(0);
                    let bonus = self.combined(costs, list, source).wrapping_sub(base);
                    if bonus != 0 {
                        let per = if rel.source_op == 8 {
                            mana
                        } else if stat == 11 {
                            stamina
                        } else {
                            life
                        };
                        total = total.wrapping_add(bonus.wrapping_mul(i32::from(per)) << 6);
                    }
                }
                11 => {
                    if owner_stat != 0 && matches!(Self::unit_type(l.owner), Some(unit_type::PLAYER | unit_type::MONSTER)) {
                        let v = self.combined(costs, list, source);
                        if v != 0 {
                            total = total.wrapping_add(super::affix::apply_percent(owner_stat, v, 100));
                        }
                    }
                }
                _ => {}
            }
        }
        total
    }

    /// Update a full stat value.
    fn set_full(&mut self, cost: Option<&StatCost>, list: usize, k: u32, value: i32) {
        let l = &mut self.lists[list];
        let Some(cost) = cost else {
            // Only valid stat IDs reach this lookup because zero retention and formula flags
            // require a row.
            return;
        };
        if !l.full.contains_key(&k) && value == 0 {
            return;
        }
        if value == 0 && !cost.keep_zero {
            l.full.remove(&k);
        } else {
            l.full.insert(k, value);
            if cost.has_op45 {
                l.flags |= lflag::OP45;
            }
        }
    }

    /// Propagate the value delta to dependent lists.
    fn propagate_delta(&mut self, cost: &StatCost, list: usize, k: u32, delta: i32) {
        let l = &mut self.lists[list];
        let v = l.full.get(&k).copied().unwrap_or(0).wrapping_add(delta);
        l.full.insert(k, v);
        if v > 0 && cost.has_op45 {
            l.flags |= lflag::OP45;
        }
        if v == 0 && !cost.keep_zero {
            l.full.remove(&k);
        }
    }

    /// Recalculate stats affected by a formula.
    fn apply_complex(&mut self, costs: &[StatCost], list: usize, k: u32, stat: usize) -> i32 {
        let value = self.combined(costs, list, k);
        let cost = &costs[stat];
        if !cost.has_op_base_deps {
            self.set_full(Some(cost), list, k, value);
            return value;
        }
        if value == 0 {
            self.set_full(Some(cost), list, k, 0);
        }
        let mut all_zero = true;
        for n in 0..3 {
            let related = cost.op_stat[n];
            if related == 0xFFFF {
                break;
            }
            let rk = u32::from(related) << 16;
            let rv = if usize::from(related) < costs.len() {
                let rv = self.apply_complex(costs, list, rk, usize::from(related));
                self.set_full(costs.get(usize::from(related)), list, rk, rv);
                rv
            } else {
                0
            };
            if rv == 0 {
                continue;
            }
            let rel = cost.relations[n];
            let l = &self.lists[list];
            match cost.op {
                0 | 8 | 9 | 10 | 11 => {}
                2 | 3 => {
                    if matches!(l.owner_type, unit_type::PLAYER | unit_type::MONSTER)
                        && rel.op_base != 0xFFFF
                        && self.value_by_key(costs, list, u32::from(rel.op_base) << 16, false)
                            .wrapping_add(self.env.state_base_value(rel.op_base))
                            > 0
                    {
                        all_zero = false;
                    }
                }
                4 | 5 => {
                    if let Some(att) = l.attached
                        && matches!(att.kind, unit_type::PLAYER | unit_type::MONSTER)
                        && rel.op_base != 0xFFFF
                        && self.current_stat(costs, att, u32::from(rel.op_base))
                            .wrapping_add(self.env.state_base_value(rel.op_base))
                            > 0
                    {
                        all_zero = false;
                    }
                }
                6 | 7 => {
                    if l.owner_type == unit_type::PLAYER || l.owner_type == unit_type::MONSTER {
                        all_zero = false;
                    }
                }
                13 => {
                    if l.owner_type == unit_type::ITEM {
                        all_zero = false;
                    }
                }
                _ => all_zero = false,
            }
        }
        if !(all_zero && value != 0) {
            return value;
        }
        self.set_full(Some(cost), list, k, value);
        for n in 0..64 {
            let dep = costs[stat].dependents[n];
            if dep == 0xFFFF {
                return value;
            }
            let dk = u32::from(dep) << 16;
            if usize::from(dep) < costs.len() {
                let dv = self.apply_complex(costs, list, dk, usize::from(dep));
                self.set_full(costs.get(usize::from(dep)), list, dk, dv);
            }
        }
        value
    }

    /// Propagate a changed stat through the graph.
    pub(crate) fn propagate(&mut self, costs: &[StatCost], list: usize, k: u32, delta: i32) {
        if delta == 0 {
            return;
        }
        let stat = (k >> 16) as usize;
        let Some(cost) = costs.get(stat) else { return };
        let flags = self.lists[list].flags;
        if flags & lflag::INACTIVE != 0 {
            return;
        }
        let no_parent_walk = cost.damage_related();
        let mut cur = if flags & lflag::EX != 0 { Some(list) } else { self.lists[list].parent };
        while let Some(l) = cur {
            if !cost.has_op_base_deps && !cost.referenced_by_op_stat {
                self.propagate_delta(cost, l, k, delta);
            } else {
                self.apply_complex(costs, l, k, stat);
            }
            let f = self.lists[l].flags;
            cur = self.lists[l].parent;
            if f & lflag::INACTIVE != 0 {
                return;
            }
            if no_parent_walk && f & lflag::NO_CALC_BONUS != 0 {
                return;
            }
        }
    }

    /// Reapply operations 4 and 5 from the effective array when attachment changes.
    fn reapply_op45(&mut self, costs: &[StatCost], list: usize) {
        let keys: Vec<u32> = self.lists[list]
            .effective()
            .keys()
            .copied()
            .filter(|k| costs.get((k >> 16) as usize).is_some_and(|c| c.has_op45))
            .take(16)
            .collect();
        for k in keys {
            self.apply_complex(costs, list, k, (k >> 16) as usize);
        }
    }

    /// Detach the list and recalculate affected stats.
    pub(crate) fn detach(&mut self, costs: &[StatCost], list: usize) {
        let parent = self.lists[list].parent;
        if let Some(p) = parent {
            if self.lists[p].ex() {
                if self.lists[p].active_head == Some(list) {
                    self.lists[p].active_head = self.lists[list].prev;
                }
                if self.lists[p].inactive_head == Some(list) {
                    self.lists[p].inactive_head = self.lists[list].prev;
                }
            }
            self.lists[list].parent = None;
        }
        let (prev, next) = (self.lists[list].prev, self.lists[list].next);
        if let Some(n) = next {
            self.lists[n].prev = prev;
        }
        if let Some(p) = prev {
            self.lists[p].next = next;
        }
        let flags = self.lists[list].flags;
        self.lists[list].prev = None;
        self.lists[list].next = None;
        self.lists[list].attached = None;
        if flags & lflag::INACTIVE != 0 {
            return;
        }
        if flags & lflag::EX != 0 && flags & lflag::OP45 != 0 {
            self.reapply_op45(costs, list);
        }
        if let Some(p) = parent {
            let flags = self.lists[list].flags;
            let entries: Vec<(u32, i32)> = self.lists[list].effective().iter().map(|(&k, &v)| (k, v)).collect();
            for (k, v) in entries {
                if flags & lflag::NO_CALC_BONUS != 0 && costs.get((k >> 16) as usize).is_none_or(|c| c.damage_related()) {
                    continue;
                }
                self.propagate(costs, p, k, v.wrapping_neg());
            }
        }
    }

    /// Attach a list to a unit.
    pub(crate) fn attach(&mut self, costs: &[StatCost], unit: UnitRef, list: usize, active: bool) {
        let Some(parent) = self.root(unit).filter(|&r| self.lists[r].ex()) else { return };
        self.detach(costs, list);
        let mut ancestor = Some(parent);
        while let Some(a) = ancestor {
            if a == list {
                return;
            }
            ancestor = self.lists[a].parent;
        }
        if self.lists[list].flags & 4 != 0 {
            self.lists[parent].flags |= 2;
        }
        if self.lists[list].flags & lflag::INACTIVE != 0 {
            let head = self.lists[parent].inactive_head;
            self.lists[list].prev = head;
            if let Some(h) = head {
                self.lists[h].next = Some(list);
            }
            self.lists[list].next = None;
            self.lists[parent].inactive_head = Some(list);
            self.lists[list].parent = Some(parent);
            self.lists[list].attached = Some(unit);
            return;
        }
        let head = self.lists[parent].active_head;
        self.lists[list].prev = head;
        if let Some(h) = head {
            self.lists[h].next = Some(list);
        }
        self.lists[list].parent = Some(parent);
        self.lists[parent].active_head = Some(list);
        self.lists[list].attached = Some(unit);
        let flags = self.lists[list].flags;
        if flags & lflag::EX != 0 && flags & lflag::OP45 != 0 {
            self.reapply_op45(costs, list);
        }
        let entries: Vec<(u32, i32)> = self.lists[list].effective().iter().map(|(&k, &v)| (k, v)).collect();
        if active {
            self.lists[list].flags &= !lflag::NO_CALC_BONUS;
            for (k, v) in entries {
                self.propagate(costs, parent, k, v);
            }
        } else {
            self.lists[list].flags |= lflag::NO_CALC_BONUS;
            for (k, v) in entries {
                if costs.get((k >> 16) as usize).is_some_and(|c| !c.damage_related()) {
                    self.propagate(costs, parent, k, v);
                }
            }
        }
    }

    /// Increment a stat and propagate the change.
    pub(crate) fn add_stat(&mut self, costs: &[StatCost], list: usize, stat: u32, value: i32, layer: u32) {
        if value == 0 {
            return;
        }
        let k = key(stat, layer);
        let l = &mut self.lists[list];
        let v = l.base.get(&k).copied().unwrap_or(0).wrapping_add(value);
        if v == 0 {
            l.base.remove(&k);
        } else {
            l.base.insert(k, v);
        }
        self.propagate(costs, list, k, value);
    }

    /// Replace a stat and propagate the change.
    pub(crate) fn set_stat(&mut self, costs: &[StatCost], list: usize, stat: u32, value: i32, layer: u32) -> bool {
        let k = key(stat, layer);
        let l = &mut self.lists[list];
        let old = l.base.get(&k).copied();
        if old.is_none() && value == 0 {
            return false;
        }
        let delta = value.wrapping_sub(old.unwrap_or(0));
        if delta == 0 {
            return false;
        }
        if value == 0 {
            l.base.remove(&k);
        } else {
            l.base.insert(k, value);
        }
        self.propagate(costs, list, k, delta);
        true
    }

    /// Clear each base stat individually to propagate each change.
    pub(crate) fn remove_all_stats(&mut self, costs: &[StatCost], list: usize) {
        let keys: Vec<u32> = self.lists[list].base.keys().copied().collect();
        for k in keys {
            self.set_stat(costs, list, k >> 16, 0, k & 0xFFFF);
        }
    }

    /// Search the root's active chain before its inactive chain.
    pub(crate) fn by_state(&self, unit: UnitRef, state: u16) -> Option<usize> {
        let root = self.root(unit)?;
        if state == 0 || !self.lists[root].ex() {
            return None;
        }
        for head in [self.lists[root].active_head, self.lists[root].inactive_head] {
            let mut cur = head;
            while let Some(c) = cur {
                if self.lists[c].state == state {
                    return Some(c);
                }
                cur = self.lists[c].prev;
            }
        }
        None
    }

    /// Toggle whether the state contributes stats.
    pub(crate) fn toggle_state_disabled(&mut self, costs: &[StatCost], unit: UnitRef, state: u16, disabled: bool) -> bool {
        let Some(list) = self.by_state(unit, state) else { return false };
        let inactive = self.lists[list].flags & lflag::INACTIVE != 0;
        if disabled == inactive {
            return false;
        }
        self.detach(costs, list);
        if disabled {
            self.lists[list].flags |= lflag::INACTIVE;
        } else {
            self.lists[list].flags &= !lflag::INACTIVE;
        }
        self.attach(costs, unit, list, true);
        true
    }

    /// Update item stat activity, accounting for the swap arm.
    pub(crate) fn set_item_stat_active(&mut self, costs: &[StatCost], unit: UnitRef, item: UnitRef, active: bool, swap_arm: bool) {
        let Some(list) = self.root(item) else { return };
        if swap_arm {
            self.detach(costs, list);
            return;
        }
        if self.lists[list].attached == Some(unit) {
            let off = self.lists[list].flags & lflag::NO_CALC_BONUS != 0;
            if active && off {
                self.toggle_item_damage(costs, unit, list, true);
            } else if !active && !off {
                self.toggle_item_damage(costs, unit, list, false);
            }
        } else {
            self.attach(costs, unit, list, active);
            self.lists[list].attached = Some(unit);
        }
    }

    /// Activate or deactivate stats after attachment.
    fn toggle_item_damage(&mut self, costs: &[StatCost], unit: UnitRef, list: usize, on: bool) {
        let Some(root) = self.root(unit).filter(|&r| self.lists[r].ex()) else { return };
        if on {
            self.lists[list].flags &= !lflag::NO_CALC_BONUS;
        } else {
            self.lists[list].flags |= lflag::NO_CALC_BONUS;
        }
        let entries: Vec<(u32, i32)> = self.lists[list].effective().iter().map(|(&k, &v)| (k, v)).collect();
        for (k, v) in entries {
            if costs.get((k >> 16) as usize).is_some_and(StatCost::damage_related) {
                self.propagate(costs, root, k, if on { v } else { v.wrapping_neg() });
            }
        }
    }
}
