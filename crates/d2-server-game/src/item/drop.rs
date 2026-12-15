//! Roll monster treasure classes on the victim's seed. [`DropHost::create_item`] handles item
//! creation and its separate game-seed draws.

use super::tables::{ItemTables, item_type};
use super::tc::{ParsedTc, TC_EXPANSION, TC_MONSTER, TC_SET_FLAG, TC_UNIQUE_FLAG, TreasureClasses};
use crate::seed::Seed;

/// Item quality IDs.
pub(crate) mod quality {
    pub(crate) const INVALID: i32 = 0;
    pub(crate) const LOW: i32 = 1;
    pub(crate) const NORMAL: i32 = 2;
    pub(crate) const SUPERIOR: i32 = 3;
    pub(crate) const MAGIC: i32 = 4;
    pub(crate) const SET: i32 = 5;
    pub(crate) const RARE: i32 = 6;
    pub(crate) const UNIQUE: i32 = 7;
    pub(crate) const CRAFTED: i32 = 8;
}

/// Per-roll inputs shared by a monster's root class and all nested picks.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DropConditions<'a> {
    pub(crate) item_find: bool,
    pub(crate) desecrated: bool,
    pub(crate) boss_row: Option<usize>,
    pub(crate) herald_tier: i32,
    pub(crate) herald_treasure_level: i32,
    pub(crate) open_host: bool,
    pub(crate) ladder: bool,
    pub(crate) game_quests: Option<&'a crate::quest::Record>,
}

/// The game, victim and attacker inputs of one drop, resolved by the caller.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DropContext<'a> {
    pub(crate) expansion: bool,
    pub(crate) difficulty: u8,
    /// Use the living party count in the same level, clamped to 1 through 8. Default to one without
    /// a player owner or attacker.
    pub(crate) nearby_players: i32,
    /// Number of players in the game.
    pub(crate) player_count: i32,
    /// The victim's `monster_playercount` stat when the victim is a monster.
    pub(crate) monster_playercount: Option<i32>,
    /// Combined magic find of attacker and owner.
    pub(crate) magic_find: i32,
    /// `item_goldbonus` of the attacker plus its owner; `None` without an attacker.
    pub(crate) gold_bonus: Option<i32>,
    /// Victim level.
    pub(crate) victim_level: i32,
    pub(crate) conditions: DropConditions<'a>,
}

/// What the drop asks of the game.
pub(crate) trait DropHost {
    /// The victim's unit seed.
    fn seed(&mut self) -> &mut Seed;
    /// Create an item of the requested class and quality and return its handle.
    fn create_item(&mut self, class_id: i32, quality: i32, file_index: i32, drop_flags: i32) -> Option<usize>;
    /// Test item type membership.
    fn item_is_gold(&self, item: usize) -> bool;
    /// Base item type.
    fn item_type(&self, item: usize) -> i32;
    fn item_gold(&self, item: usize) -> i32;
    fn set_item_gold(&mut self, item: usize, gold: i32);
}

/// One pending treasure class traversal step.
#[derive(Clone, Copy, Debug, Default)]
struct StackEntry {
    tc: Option<usize>,
    picks: i32,
    ratios: [u16; 6],
}

/// Adjust the quality chance for magic find.
pub(crate) fn adjust_drop(magic_find: i32, diminish: i32, adjusted: i32) -> i32 {
    if magic_find <= 110 {
        return magic_find;
    }
    let mf = magic_find - 100;
    adjusted.wrapping_mul(mf) / (mf + diminish) + 100
}

/// Apply the modifier in 1024ths before testing whether the draw is below 0x80.
fn cascade_hit(seed: &mut Seed, chance: i32, modifier: u16) -> bool {
    let reduce = (u32::from(modifier).wrapping_mul(chance as u32) as i32) / 1024;
    let roll = chance.wrapping_sub(reduce);
    if roll <= 0 {
        return true;
    }
    seed.draw_below(roll) < 0x80
}

/// Roll the item's quality.
pub(crate) fn item_quality(tables: &ItemTables, class_id: i32, ctx: &DropContext<'_>, seed: &mut Seed, mods: &[u16; 6]) -> i32 {
    let Some(item) = tables.item(class_id) else { return 0 };
    let Some(type_row) = tables.item_type_row(item.item_type()) else { return 0 };
    if type_row.normal() {
        return quality::NORMAL;
    }
    if item.unique() {
        return quality::UNIQUE;
    }
    if type_row.magic() && item.quest() {
        return quality::UNIQUE;
    }
    let ratio = *tables.quality_ratio(class_id).expect("TableQualityRatioGetLine halts without a row");
    let diff = ctx.victim_level.wrapping_sub(i32::from(item.level()));
    let mf = ctx.magic_find;
    let mut has_mf = false;
    let mut superior_only = false;
    if mf != 0 {
        if mf <= -100 {
            superior_only = true;
        } else {
            has_mf = true;
        }
    }
    if !superior_only {
        let mf_base = mf + 100;
        // Apply magic find to the unique, set and rare chances with their respective minimums.
        let steps: [(i32, i32, i32, i32, usize, i32, bool); 3] = [
            (ratio.unique[0], ratio.unique[1], ratio.unique[2], 250, 3, quality::UNIQUE, true),
            (ratio.set[0], ratio.set[1], ratio.set[2], 500, 2, quality::SET, true),
            (ratio.rare[0], ratio.rare[1], ratio.rare[2], 600, 1, quality::RARE, type_row.rare()),
        ];
        for (base, divisor, min, diminish, mod_index, result, enabled) in steps {
            if !enabled {
                continue;
            }
            let rolled = base.wrapping_sub(diff / divisor);
            let mut chance = rolled.wrapping_mul(0x80);
            if has_mf {
                let adjusted = adjust_drop(mf_base, diminish, diminish);
                if adjusted != 0 {
                    chance = rolled.wrapping_mul(0x3200) / adjusted;
                }
            }
            if chance <= min {
                chance = min;
            }
            if cascade_hit(seed, chance, mods[mod_index]) {
                return result;
            }
        }
        if type_row.magic() {
            return quality::MAGIC;
        }
        let rolled = ratio.magic[0].wrapping_sub(diff / ratio.magic[1]);
        let mut chance = rolled.wrapping_mul(0x80);
        if has_mf {
            chance = rolled.wrapping_mul(0x3200) / mf_base;
        }
        if chance <= ratio.magic[2] {
            chance = ratio.magic[2];
        }
        if cascade_hit(seed, chance, mods[0]) {
            return quality::MAGIC;
        }
    }
    let roll = ratio.hi_quality[0].wrapping_sub(diff / ratio.hi_quality[1]).wrapping_mul(0x80);
    if roll <= 0 || seed.draw_below(roll) < 0x80 {
        return quality::SUPERIOR;
    }
    let roll = ratio.normal[0].wrapping_sub(diff / ratio.normal[1]).wrapping_mul(0x80);
    if roll <= 0 {
        return quality::NORMAL;
    }
    if seed.draw_below(roll) < 0x80 { quality::NORMAL } else { quality::LOW }
}

/// Adjust NoDrop for player count using 53-bit precision.
fn adjusted_nodrop(ctx: &DropContext<'_>, nodrop: i32, total: u32) -> i32 {
    let mut n = ctx.nearby_players + (ctx.player_count - ctx.nearby_players) / 2;
    if let Some(count) = ctx.monster_playercount {
        let count = count.max(1);
        if n >= count {
            n = count;
        }
    }
    if n <= 1 {
        return nodrop;
    }
    let ratio = f64::from(nodrop) / f64::from(nodrop.wrapping_add(total as i32));
    let mut pow = ratio;
    for _ in 1..n {
        pow *= ratio;
    }
    let p = 1.0 - pow;
    if p != 0.0 { ((1.0 - p) * f64::from(total as i32) / p) as i32 } else { 0 }
}

/// Return up to `max_items` created item handles. The default limit is six.
#[allow(clippy::too_many_arguments)]
pub(crate) fn roll_item_to_drop(
    tables: &ItemTables,
    tcs: &TreasureClasses,
    host: &mut dyn DropHost,
    ctx: &DropContext<'_>,
    treasure: usize,
    forced_quality: i32,
    max_items: i32,
) -> Vec<usize> {
    let mut forced_quality = forced_quality;
    let mut max_items = if max_items <= 0 { 6 } else { max_items };
    let mut ctx_owned = *ctx;
    let mut extra_picks = 0;
    if d2_mod::has_global_hooks() {
        let mut payload = crate::mod_hooks::ServerDropRollPayload {
            treasure_class: treasure as u32,
            difficulty: ctx_owned.difficulty,
            expansion: ctx_owned.expansion,
            magic_find: ctx_owned.magic_find,
            forced_quality,
            max_items,
            extra_picks: 0,
        };
        if let Some(report) = crate::mod_hooks::dispatch_drop_roll(&mut payload) {
            if report.cancelled {
                return Vec::new();
            }
            ctx_owned.magic_find = payload.magic_find;
            forced_quality = payload.forced_quality;
            max_items = payload.max_items.max(1);
            extra_picks = payload.extra_picks;
        }
    }
    let ctx = &ctx_owned;
    let expansion = ctx.expansion;
    let mut created = Vec::new();
    let mut throwables = 0;
    let mut stack = [StackEntry::default(); 64];
    let root: &ParsedTc = &tcs.classes[treasure];
    let mut picks = root.picks.wrapping_abs();
    if picks < 2 {
        picks = 1;
    }
    if extra_picks != 0 {
        picks = picks.saturating_add(extra_picks).max(0);
    }
    stack[0] = StackEntry { tc: Some(treasure), picks, ratios: root.chances.map(|c| c as u16) };
    let mut depth: usize = 1;
    loop {
        depth -= 1;
        let mut current = depth;
        let total_of = |tc: &ParsedTc| if expansion { tc.total_expansion } else { tc.total_classic };
        if let Some(tc) = stack[current].tc
            && total_of(&tcs.classes[tc]) != 0
        {
            let mut parent = current;
            loop {
                depth = parent;
                if stack[current].picks == 0 {
                    break;
                }
                let tc_index = stack[current].tc.expect("stack slot");
                let tc = &tcs.classes[tc_index];
                let total = total_of(tc) as u32;
                // A failed child consumes its parent's pick without drawing on
                // the child or discarding the parent's remaining siblings.
                if total == 0 || !tc.rule.allows(ctx) {
                    break;
                }
                let roll: u32;
                if tc.picks >= 0 {
                    let mut nodrop = tc.nodrop;
                    if nodrop != 0 {
                        nodrop = adjusted_nodrop(ctx, nodrop, total);
                    }
                    let ignore_nodrop = ctx.conditions.item_find && !tc.rule.no_always_spawn;
                    let weight = if ignore_nodrop { total } else { (nodrop as u32).wrapping_add(total) };
                    let r = host.seed().draw_below(weight as i32);
                    if ignore_nodrop {
                        roll = r;
                    } else if r as i32 >= nodrop {
                        roll = r.wrapping_sub(nodrop as u32);
                    } else {
                        stack[current].picks -= 1;
                        parent = depth;
                        continue;
                    }
                } else {
                    let r = (-stack[current].picks).wrapping_sub(tc.picks);
                    if r >= total as i32 {
                        break;
                    }
                    roll = r as u32;
                }
                // pick_entry
                stack[current].picks -= 1;
                let remaining = stack[current].picks;
                let count = tc.entries.len() as i32;
                let mut index: i32;
                let mut found = false;
                if expansion {
                    let (mut lo, mut hi) = (0i32, count);
                    index = 0;
                    if count > 0 {
                        loop {
                            let mid = (hi - lo) / 2 + lo;
                            let cumulative = tc.entries[mid as usize].cumulative_expansion;
                            let mut next_hi = mid;
                            if roll as i32 > cumulative {
                                lo = mid + 1;
                                next_hi = hi;
                            } else if cumulative <= roll as i32 {
                                if lo < hi {
                                    index = mid;
                                    found = true;
                                }
                                break;
                            }
                            hi = next_hi;
                            if lo >= hi {
                                break;
                            }
                        }
                    }
                    if !found {
                        index = (lo - 1).max(0);
                    }
                } else {
                    index = 0;
                    while index < count {
                        let entry = &tc.entries[index as usize];
                        if entry.flags & TC_EXPANSION == 0
                            && (index >= count - 1 || tc.entries[index as usize + 1].cumulative_classic > roll as i32)
                        {
                            break;
                        }
                        index += 1;
                    }
                }
                if index < count {
                    let entry = tc.entries[index as usize];
                    if entry.flags & TC_MONSTER != 0 {
                        let nested = tcs.by_level(entry.item_class_id as u16, 0);
                        if remaining > 0 {
                            depth = parent + 1;
                        }
                        assert!(depth < 0x40, "treasure-class stack overflow halts the game");
                        let nested_tc = nested.map(|n| &tcs.classes[n]);
                        let mut nested_picks = nested_tc.map_or(0, |t| t.picks).wrapping_abs();
                        if nested_picks <= 1 {
                            nested_picks = 1;
                        }
                        let parent_ratios = stack[parent].ratios;
                        let nested_ratios = nested_tc.map_or([0; 6], |t| t.chances.map(|c| c as u16));
                        let mut ratios = [0u16; 6];
                        for k in 0..6 {
                            ratios[k] = if parent_ratios[k] == 0 {
                                nested_ratios[k]
                            } else if nested_ratios[k] > parent_ratios[k] {
                                nested_ratios[k]
                            } else {
                                parent_ratios[k]
                            };
                        }
                        stack[depth] = StackEntry { tc: nested, picks: nested_picks, ratios };
                        current = depth;
                    } else {
                        let class_id = entry.item_class_id as u16;
                        if class_id != 0xFFFF {
                            'item: {
                                let mut class_id = i32::from(class_id);
                                if !expansion {
                                    let Some(row) = tables.item(class_id) else { break 'item };
                                    if row.version() >= 100 {
                                        break 'item;
                                    }
                                    let ratios = &mut stack[parent].ratios;
                                    let merged = [
                                        entry.mods[super::tc::TcEntry::MAGIC_MOD],
                                        entry.mods[super::tc::TcEntry::RARE_MOD],
                                        entry.mods[super::tc::TcEntry::SET_MOD],
                                        entry.mods[super::tc::TcEntry::UNIQUE_MOD],
                                        entry.mods[super::tc::TcEntry::MOD_0X30],
                                        entry.mods[super::tc::TcEntry::MOD_0X32],
                                    ];
                                    for k in 0..6 {
                                        if merged[k] as u16 > ratios[k] {
                                            ratios[k] = merged[k] as u16;
                                        }
                                    }
                                }
                                let mut file_index = 0;
                                let item_quality_value = if entry.flags & TC_UNIQUE_FLAG != 0 {
                                    file_index = i32::from(entry.item_link_node_id as u16) + 1;
                                    quality::UNIQUE
                                } else if entry.flags & TC_SET_FLAG != 0 {
                                    file_index = i32::from(entry.item_link_node_id as u16) + 1;
                                    quality::SET
                                } else if forced_quality == quality::INVALID {
                                    let mods = stack[current].ratios;
                                    item_quality(tables, class_id, ctx, host.seed(), &mods)
                                } else {
                                    forced_quality
                                };
                                let mut drop_flags = 0;
                                let r4 = stack[current].ratios[4];
                                if r4 > 0 && host.seed().draw() & 0x3FF < u32::from(r4) {
                                    drop_flags = 4;
                                }
                                let r5 = stack[current].ratios[5];
                                if r5 > 0 && host.seed().draw() & 0x3FF < u32::from(r5) {
                                    drop_flags |= 0x10;
                                }
                                if !expansion {
                                    let throwable = tables
                                        .item(class_id)
                                        .and_then(|row| tables.item_type_row(row.item_type()))
                                        .is_some_and(|t| t.throwable());
                                    if throwable {
                                        if throwables < 10 {
                                            stack[current].picks += 1;
                                            throwables += 1;
                                            break 'item;
                                        }
                                        class_id = tables.class_from_code(0x2064_736C).unwrap_or(-1) & 0xFFFF;
                                        throwables += 1;
                                    }
                                }
                                if let Some(item) = host.create_item(class_id, item_quality_value, file_index, drop_flags) {
                                    let link = entry.item_link_node_id as u16;
                                    if host.item_is_gold(item) && link != 0 {
                                        let gold = host.item_gold(item);
                                        host.set_item_gold(item, (gold.wrapping_mul(i32::from(link)) >> 8).max(0));
                                    }
                                    created.push(item);
                                    if created.len() as i32 >= max_items {
                                        return created;
                                    }
                                    apply_gold_bonus(host, item, ctx.gold_bonus);
                                }
                            }
                        }
                    }
                }
                // next_pick
                parent = depth;
            }
        }
        if depth == 0 {
            return created;
        }
    }
}

/// Apply the gold bonus.
fn apply_gold_bonus(host: &mut dyn DropHost, item: usize, bonus: Option<i32>) {
    let Some(bonus) = bonus else { return };
    if host.item_type(item) != item_type::GOLD {
        return;
    }
    let total = bonus.wrapping_add(100);
    let gold = host.item_gold(item);
    host.set_item_gold(item, (gold.wrapping_mul(total) / 100).max(0));
}

/// Monster traits that select a treasure class.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VictimKind {
    Normal,
    /// Champion treasure class selection.
    Champion,
    /// Unique monster treasure class selection.
    Unique,
    /// A boss number with its SuperUniques TC (or `None` for a missing row: TC3).
    SuperUnique(Option<i16>),
}

/// Select the monster's treasure class unless the caller supplies the quest override.
pub(crate) fn select_treasure_class(treasure: &[[i16; 4]; 3], difficulty: u8, kind: VictimKind, quest_tc4: bool) -> u16 {
    let row = &treasure[usize::from(difficulty).min(2)];
    let tc = match kind {
        VictimKind::SuperUnique(Some(tc)) => tc,
        VictimKind::SuperUnique(None) | VictimKind::Unique => row[2],
        VictimKind::Champion => row[1],
        VictimKind::Normal => row[0],
    };
    if quest_tc4 && row[3] as u16 > 0 { row[3] as u16 } else { tc as u16 }
}

/// Apply the monster's level band once, before following nested class links.
pub(crate) fn roll_item_and_get_treasure_class(
    tables: &ItemTables,
    tcs: &TreasureClasses,
    host: &mut dyn DropHost,
    ctx: &DropContext<'_>,
    selected: u16,
    level_band: i32,
) -> Vec<usize> {
    let Some(treasure) = tcs.by_level(selected, level_band) else { return Vec::new() };
    roll_item_to_drop(tables, tcs, host, ctx, treasure, quality::INVALID, 0)
}
