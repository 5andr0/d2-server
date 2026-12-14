//! Generate items for drops. The game stream supplies a unit seed for base stats and a modifier
//! seed for affixes, ethereal status and sockets. [`super::affix`] handles quality bonuses and
//! special affixes. Unsupported steps stop further draws for that step and are recorded in
//! [`Item::unported`].

use std::collections::BTreeMap;

use super::affix::{self, ForcedAffixes, ModList};
use super::drop::quality;
use super::tables::{ItemTables, item_type};
use crate::seed::Seed;

/// Item flags shared by generation and serialization.
pub(crate) mod flag {
    pub(crate) const RELOAD: u32 = 0x1;
    pub(crate) const CURSOR: u32 = 0x4;
    pub(crate) const IGNORE: u32 = 0x8;
    pub(crate) const IDENTIFIED: u32 = 0x10;
    pub(crate) const REMOVED: u32 = 0x20;
    pub(crate) const BROKEN: u32 = 0x100;
    pub(crate) const RESTORED: u32 = 0x200;
    pub(crate) const SORTED: u32 = 0x400;
    pub(crate) const SOCKETED: u32 = 0x800;
    pub(crate) const NEW: u32 = 0x2000;
    pub(crate) const DISABLED: u32 = 0x4000;
    /// Ear from a hardcore character.
    pub(crate) const HARDCORE: u32 = 0x8000;
    pub(crate) const BODYPART: u32 = 0x1_0000;
    pub(crate) const SERVER: u32 = 0x8_0000;
    pub(crate) const COMPACT: u32 = 0x20_0000;
    pub(crate) const ETHEREAL: u32 = 0x40_0000;
    pub(crate) const SAVED: u32 = 0x80_0000;
    pub(crate) const PLAYERNAME: u32 = 0x100_0000;
    pub(crate) const CRUDE: u32 = 0x200_0000;
    pub(crate) const RUNEWORD: u32 = 0x400_0000;
}

/// Item stat IDs.
pub(crate) mod stat {
    pub(crate) const GOLD: u32 = 14;
    pub(crate) const TOBLOCK: u32 = 20;
    pub(crate) const MINDAMAGE: u32 = 21;
    pub(crate) const MAXDAMAGE: u32 = 22;
    pub(crate) const SECONDARY_MINDAMAGE: u32 = 23;
    pub(crate) const SECONDARY_MAXDAMAGE: u32 = 24;
    pub(crate) const ARMORCLASS: u32 = 31;
    pub(crate) const VELOCITYPERCENT: u32 = 67;
    pub(crate) const ATTACKRATE: u32 = 68;
    pub(crate) const QUANTITY: u32 = 70;
    pub(crate) const DURABILITY: u32 = 72;
    pub(crate) const MAXDURABILITY: u32 = 73;
    pub(crate) const ITEM_THROW_MINDAMAGE: u32 = 159;
    pub(crate) const ITEM_THROW_MAXDAMAGE: u32 = 160;
    pub(crate) const ITEM_NUMSOCKETS: u32 = 194;
    pub(crate) const QUESTITEMDIFFICULTY: u32 = 356;
}

/// Item placement modes.
pub(crate) mod mode {
    pub(crate) const CONTAINER: u8 = 0;
    pub(crate) const EQUIPMENT: u8 = 1;
    pub(crate) const BELT: u8 = 2;
    pub(crate) const GROUND: u8 = 3;
    pub(crate) const CURSOR: u8 = 4;
    pub(crate) const DROPPED: u8 = 5;
    /// Socket filler in its parent's inventory.
    pub(crate) const SOCKETED: u8 = 6;
}

/// No storage page.
pub(crate) const PAGE_NONE: u8 = 0xFF;

/// Game resources needed to create an item.
pub(crate) trait ItemUnits {
    /// Draw the unit and modifier seeds before allocating the ID. Return `(guid, unit seed, item
    /// seed)`.
    fn create_item_unit(&mut self) -> (u32, Seed, Seed);

    /// One bit per uniqueitems row. `None` disables both filtering and marking.
    fn unique_spawn(&mut self) -> Option<&mut [u32]> {
        None
    }
}

impl ItemUnits for crate::seed::streams::GameRng {
    fn create_item_unit(&mut self) -> (u32, Seed, Seed) {
        let unit = self.create_unit(crate::seed::streams::UnitType::Item);
        (unit.guid, unit.seed.expect("item unit seed"), unit.item_seed.expect("item modifier seed"))
    }
}

/// A server item unit.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) guid: u32,
    pub(crate) class_id: i32,
    pub(crate) code: u32,
    pub(crate) item_type: i32,
    pub(crate) quality: i32,
    pub(crate) file_index: i32,
    pub(crate) item_level: i32,
    pub(crate) version: u16,
    pub(crate) flags: u32,
    pub(crate) mode: u8,
    pub(crate) page: u8,
    /// Last container the item left for the cursor. Removal messages use this
    /// page even after a later placement. It is not part of the save record.
    pub(crate) previous_page: u8,
    pub(crate) body_loc: u8,
    /// Ground subtile, or the grid cell inside a container.
    pub(crate) pos: (i32, i32),
    pub(crate) seed: Seed,
    pub(crate) item_seed: Seed,
    pub(crate) init_seed: u32,
    pub(crate) mod_seed: u32,
    pub(crate) stats: BTreeMap<u32, i32>,
    pub(crate) variant: u8,
    /// Three one-based prefix and suffix IDs. Books and scrolls store their row index in the first
    /// suffix.
    pub(crate) prefixes: [u16; 3],
    pub(crate) suffixes: [u16; 3],
    pub(crate) rare_prefix: u16,
    pub(crate) rare_suffix: u16,
    pub(crate) auto_magic: u16,
    /// The modifier stat lists below the item's own base list, oldest first.
    pub(crate) mods: Vec<ModList>,
    /// Despawn frame. Initial placement leaves it zero. Explicit drops and room restoration set it.
    pub(crate) action_stamp: u32,
    pub(crate) unported: Vec<&'static str>,
    /// Socket fillers in insertion order.
    pub(crate) socketed: Vec<Item>,
    /// The saved native record and its live projection follow this unit through copies and transfers.
    pub(crate) native: Option<std::sync::Arc<super::native::Origin>>,
    /// Name, ear level and realm data.
    pub(crate) named: Named,
}

/// Saved fields for ears, personalized items and realm data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Named {
    /// Victim or personalizing player name without the terminating zero.
    pub(crate) name: Vec<u8>,
    /// Level of the ear's victim.
    pub(crate) ear_level: u8,
    /// The two realm-data dwords; the save form writes them only when the second is nonzero.
    pub(crate) realm: (u32, u32),
}

impl Item {
    pub(crate) fn stat(&self, id: u32) -> i32 {
        self.stats.get(&id).copied().unwrap_or(0)
    }
    pub(crate) fn set(&mut self, id: u32, value: i32) {
        self.stats.insert(id, value);
    }
}

/// Generation inputs for a drop.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GenContext {
    pub(crate) class_id: i32,
    pub(crate) quality: i32,
    pub(crate) file_index: i32,
    /// Drop flags (4 and 0x10) plus reload for class 0x187.
    pub(crate) flags: u32,
    pub(crate) item_level: i32,
    pub(crate) pos: (i32, i32),
    /// Item format, 0x65 for expansion and 2 for classic.
    pub(crate) item_format: u16,
    pub(crate) expansion: bool,
    pub(crate) difficulty: u8,
    /// Exclude ladder-only unique items in closed non-ladder realm games.
    pub(crate) closed_non_ladder: bool,
    /// Source class ID and whether the source is a player.
    pub(crate) source_class: Option<i32>,
    pub(crate) source_is_player: bool,
}

/// Monster drops use at least level 1, ground mode 3 and the reload flag for class 0x187.
pub(crate) fn drop_context(class_id: i32, quality: i32, file_index: i32, drop_flags: i32, victim_class: i32, victim_level: i32, pos: (i32, i32), expansion: bool, difficulty: u8) -> GenContext {
    let mut flags = if victim_class == 0x187 { flag::RELOAD } else { 0 };
    flags |= drop_flags as u32;
    GenContext {
        class_id,
        quality,
        file_index,
        flags,
        item_level: victim_level.max(1),
        pos,
        item_format: if expansion { 0x65 } else { 2 },
        expansion,
        difficulty,
        closed_non_ladder: false,
        source_class: Some(victim_class),
        source_is_player: false,
    }
}

/// Create a ground item in mode 3.
pub(crate) fn create_item_instance(tables: &ItemTables, units: &mut dyn ItemUnits, ctx: &GenContext) -> Option<Item> {
    create_item_instance_with_forced(tables, units, ctx, ForcedAffixes::default())
}

/// Create an item with forced prefix and suffix IDs.
pub(crate) fn create_item_instance_with_forced(tables: &ItemTables, units: &mut dyn ItemUnits, ctx: &GenContext, forced: ForcedAffixes) -> Option<Item> {
    let row = tables.item(ctx.class_id)?;
    if !ctx.expansion && row.version() >= 100 {
        return None;
    }
    // Spawnability controls random selection. Named outputs may deliberately
    // use a non-spawnable base, but still have to meet its drop condition.
    if let Some(rules) = &tables.native_drops
        && !rules.bases[ctx.class_id as usize].allows(ctx.difficulty)
    {
        return None;
    }
    let (guid, seed, item_seed) = units.create_item_unit();
    let init_seed = seed.low();
    let mod_seed = item_seed.low();
    let mut item = Item {
        guid,
        class_id: ctx.class_id,
        code: row.code(),
        item_type: row.item_type(),
        quality: 0,
        file_index: 0,
        item_level: ctx.item_level.max(1),
        version: ctx.item_format,
        // Initialize the drop before setting the server and new flags.
        flags: flag::IDENTIFIED | flag::SERVER | flag::NEW,
        mode: mode::GROUND,
        page: PAGE_NONE,
        previous_page: 0,
        body_loc: 0,
        pos: ctx.pos,
        seed,
        item_seed,
        init_seed,
        mod_seed,
        stats: BTreeMap::new(),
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
    if !init_item_base_stats(tables, &mut item, ctx, forced, units) {
        return None;
    }
    if item.item_type == item_type::PLAYER_BODY_PART && !ctx.source_is_player {
        // Discard body parts from non-player sources.
        return None;
    }
    Some(item)
}

fn durability_pair(item: &mut Item, durability: u8) {
    let max = u32::from(durability);
    let half = u32::from(durability >> 1);
    let mut current = item.seed.draw_below(half as i32).wrapping_add(half);
    if current >= 0xFF {
        current = 0xFF;
    }
    item.set(stat::DURABILITY, current as i32);
    item.set(stat::MAXDURABILITY, max.min(0xFF) as i32);
}

fn magic_or_better(item: &Item) -> bool {
    (4..=9).contains(&item.quality)
}

/// Initialize the item's base stats.
fn init_item_base_stats(tables: &ItemTables, item: &mut Item, ctx: &GenContext, forced: ForcedAffixes, units: &mut dyn ItemUnits) -> bool {
    init_base_stats(tables, item, Some(ctx), forced, true, units)
}

/// Reset base stats after a cube class change with gold 1 and no preset quantity, quality or
/// affixes.
pub(crate) fn reinit_item_base_stats(tables: &ItemTables, item: &mut Item, units: &mut dyn ItemUnits) {
    init_base_stats(tables, item, None, ForcedAffixes::default(), false, units);
}

fn init_base_stats(tables: &ItemTables, item: &mut Item, ctx: Option<&GenContext>, forced: ForcedAffixes, apply_quality: bool, units: &mut dyn ItemUnits) -> bool {
    let row = tables.item(item.class_id).expect("item row").clone();
    let type_row = tables.item_type_row(item.item_type).cloned();
    if item.item_type == item_type::GOLD {
        let mut amount = 1;
        if let Some(ctx) = ctx {
            let level = ctx.item_level;
            amount = (item.seed.draw_below(level.wrapping_mul(5)) as i32).wrapping_add(level);
            if amount <= 0 {
                amount = 1;
            }
        }
        item.set(stat::GOLD, amount.max(0));
    } else if type_row.as_ref().is_some_and(|t| t.quiver() != 0) {
        let min = row.min_stack();
        let max = row.max_stack().min(0x1FF);
        let mut amount = (item.seed.draw_below(max.wrapping_sub(min)) as i32).wrapping_add(min);
        if amount < 1 {
            amount = 1;
        }
        item.set(stat::QUANTITY, amount);
    } else if tables.is_a(item.class_id, item_type::ANY_ARMOR) {
        item.set(stat::TOBLOCK, i32::from(row.block()));
        item.set(stat::VELOCITYPERCENT, row.speed().wrapping_neg());
        durability_pair(item, row.durability());
        // Roll base defense.
        let min = row.min_ac();
        let max = row.max_ac();
        let ac = item.seed.roll_offset(min, max.wrapping_sub(min).wrapping_add(1) as u32);
        assert!(ac as u32 <= max as u32, "ItemRollBaseArmorClass halts above MaxAC");
        item.set(stat::ARMORCLASS, ac);
    } else if tables.is_a(item.class_id, item_type::WEAPON) {
        if row.stackable() {
            let min = row.min_stack();
            let max = row.max_stack().min(0x1FF);
            let mut amount = (item.seed.draw_below(max.wrapping_sub(min)) as i32).wrapping_add(min);
            if amount == 0 {
                amount = 1;
            }
            if magic_or_better(item) {
                amount = 1;
            }
            item.set(stat::QUANTITY, amount);
        }
        durability_pair(item, row.durability());
        // Set base weapon damage.
        if row.max_dam() != 0 {
            item.set(stat::MAXDAMAGE, i32::from(row.max_dam()));
        }
        if row.min_dam() != 0 {
            item.set(stat::MINDAMAGE, i32::from(row.min_dam()));
        }
        if row.min_dam2() != 0 {
            item.set(stat::SECONDARY_MINDAMAGE, i32::from(row.min_dam2()));
        }
        if row.max_dam2() != 0 {
            item.set(stat::SECONDARY_MAXDAMAGE, i32::from(row.max_dam2()));
        }
        if row.max_mis_dam() != 0 {
            item.set(stat::ITEM_THROW_MINDAMAGE, i32::from(row.min_mis_dam()));
            item.set(stat::ITEM_THROW_MAXDAMAGE, i32::from(row.max_mis_dam()));
        }
        item.set(stat::ATTACKRATE, row.speed().wrapping_neg());
    } else {
        if row.stackable() {
            let min = row.min_stack();
            let max = row.max_stack().min(0x1FF);
            let mut spawn = row.spawn_stack();
            if spawn < min || spawn == 0 {
                spawn = min;
                if min <= max {
                    spawn = max;
                }
            }
            let mut amount = (item.seed.draw_below(spawn.wrapping_sub(min)) as i32).wrapping_add(min);
            if magic_or_better(item) || amount == 0 {
                amount = 1;
            }
            item.set(stat::QUANTITY, amount);
        }
        if item.item_type == item_type::ELIXIR {
            item.unported.push("ItemModifierRollGemRuneType");
        }
    }
    if let Some(var) = type_row.as_ref().map(|t| t.var_inv_gfx()).filter(|&v| v != 0) {
        item.variant = item.seed.roll_offset(0, u32::from(var)) as u8;
    }
    let Some(ctx) = ctx.filter(|_| apply_quality) else { return true };
    let ok = apply_quality_and_affixes_forced(tables, item, ctx, forced, units);
    if row.quest() && row.quest_diff_check() {
        item.set(stat::QUESTITEMDIFFICULTY, i32::from(ctx.difficulty));
        item.flags |= flag::IDENTIFIED;
    }
    ok
}

/// Honor a requested quality for formats 1 and later. Otherwise roll unique, rare, set, magic,
/// superior and normal tiers on the item seed.
fn roll_item_quality(tables: &ItemTables, item: &mut Item, ctx: &GenContext) -> i32 {
    if item.version >= 1 && ctx.quality != quality::INVALID {
        return ctx.quality;
    }
    if item.version < 1 {
        item.unported.push("ItemRollItemQuality");
        return ctx.quality;
    }
    let ratio = *tables.quality_ratio(item.class_id).expect("TableQualityRatioGetLine halts without a row");
    let row = tables.item(item.class_id).expect("ItemRollItemQuality halts without an items row");
    if row.quest() {
        return quality::NORMAL;
    }
    let mut level = ctx.item_level;
    if tables.is_a(item.class_id, item_type::MISCELLANEOUS) || {
        level = level.wrapping_sub(i32::from(row.level()));
        level < 1
    } {
        level = 1;
    }
    let tiers = [
        (ratio.unique[0], ratio.unique[1], quality::UNIQUE),
        (ratio.rare[0], ratio.rare[1], quality::RARE),
        (ratio.set[0], ratio.set[1], quality::SET),
        (ratio.magic[0], ratio.magic[1], quality::MAGIC),
        (ratio.hi_quality[0], ratio.hi_quality[1], quality::SUPERIOR),
        (ratio.normal[0], ratio.normal[1], quality::NORMAL),
    ];
    for (base, divisor, result) in tiers {
        let range = base.wrapping_sub(level / divisor);
        if range <= 0 || item.item_seed.draw_below(range) == 0 {
            return result;
        }
    }
    (i32::from(ctx.flags as u8 & 0x40) | 0x20) >> 5
}

/// Apply quality and affixes.
pub(crate) fn apply_quality_and_affixes(tables: &ItemTables, item: &mut Item, ctx: &GenContext, units: &mut dyn ItemUnits) -> bool {
    apply_quality_and_affixes_forced(tables, item, ctx, ForcedAffixes::default(), units)
}

fn apply_quality_and_affixes_forced(tables: &ItemTables, item: &mut Item, ctx: &GenContext, forced: ForcedAffixes, units: &mut dyn ItemUnits) -> bool {
    let row = tables.item(item.class_id).expect("item row").clone();
    let type_row = tables.item_type_row(item.item_type).cloned();
    let magic_type = type_row.as_ref().is_some_and(|t| t.magic());
    let rare_type = type_row.as_ref().is_some_and(|t| t.rare());
    let normal_type = type_row.as_ref().is_some_and(|t| t.normal());
    item.auto_magic = 0;
    item.prefixes = [0; 3];
    item.suffixes = [0; 3];
    item.rare_prefix = 0;
    item.rare_suffix = 0;
    // An explicit quality consumes no draw for formats 1 and later.
    let rolled = roll_item_quality(tables, item, ctx);
    let mut ctx = *ctx;
    item.quality = if ctx.quality != quality::INVALID { ctx.quality } else { rolled };
    if magic_type {
        if row.quest() {
            item.quality = quality::UNIQUE;
        } else if !magic_or_better(item) {
            item.quality = quality::MAGIC;
        }
    }
    if !rare_type && item.quality == quality::RARE {
        item.quality = quality::MAGIC;
    }
    if row.unique() {
        item.quality = quality::UNIQUE;
    }
    if normal_type {
        item.quality = quality::NORMAL;
    }
    if item.version == 0 && item.quality != quality::NORMAL {
        item.unported.push("version-0 quality affixes");
        return true;
    }
    let mut seed = item.item_seed.low();
    match item.quality {
        quality::LOW => {
            if !affix::apply_crude(tables, item, &ctx) {
                fallback(tables, item, &mut ctx, forced, &mut seed, quality::NORMAL, units);
            }
        }
        quality::NORMAL => apply_normal_type_properties(tables, item, &ctx, forced),
        quality::SUPERIOR => {
            item.file_index = -1;
            if !affix::generate_superior(tables, item, &ctx) {
                fallback(tables, item, &mut ctx, forced, &mut seed, quality::NORMAL, units);
            }
        }
        quality::RARE => {
            item.rare_prefix = 0;
            item.rare_suffix = 0;
            if !affix::generate_rare(tables, item, &ctx, forced) {
                fallback_chain(tables, item, &mut ctx, forced, &mut seed, &[quality::MAGIC, quality::SUPERIOR, quality::NORMAL], units);
            }
        }
        quality::MAGIC => {
            if !affix::roll_magic_prefix_suffix(tables, item, &ctx, forced) {
                fallback_chain(tables, item, &mut ctx, forced, &mut seed, &[quality::SUPERIOR, quality::NORMAL], units);
            }
        }
        quality::UNIQUE => {
            item.file_index = -1;
            if !affix::roll_unique(tables, item, &ctx, units.unique_spawn()) {
                scale_durability(tables, item, 3);
                fallback_chain(tables, item, &mut ctx, forced, &mut seed, &[quality::RARE, quality::MAGIC, quality::SUPERIOR, quality::NORMAL], units);
            }
        }
        quality::SET => {
            item.file_index = -1;
            if !affix::generate_set(tables, item, &ctx) {
                scale_durability(tables, item, 2);
                fallback_chain(tables, item, &mut ctx, forced, &mut seed, &[quality::MAGIC, quality::SUPERIOR, quality::NORMAL], units);
            }
        }
        quality::CRAFTED => {
            item.rare_prefix = 0;
            item.rare_suffix = 0;
            if !affix::generate_crafted(tables, item, &ctx, forced) {
                fallback(tables, item, &mut ctx, forced, &mut seed, quality::NORMAL, units);
            }
        }
        9 => {
            item.rare_prefix = 0;
            item.rare_suffix = 0;
            let prefix = affix::select_magic_affix_versioned(tables, item, true);
            let suffix = affix::select_magic_affix_versioned(tables, item, false);
            if prefix != 0 && suffix != 0 {
                item.rare_prefix = prefix;
                item.rare_suffix = suffix;
            } else {
                fallback(tables, item, &mut ctx, forced, &mut seed, quality::NORMAL, units);
            }
        }
        _ => return false,
    }
    if item.quality <= 0 || item.quality >= 10 {
        return false;
    }
    if item.version >= 100 {
        apply_ethereal(tables, item, &ctx);
    }
    if matches!(item.quality, quality::LOW | quality::NORMAL | quality::SUPERIOR) {
        roll_socket_count(tables, item, &ctx);
    }
    let group = i32::from(row.auto_prefix() as u16);
    if item.version >= 100 && group != 0 && matches!(item.quality, 1 | 2 | 3 | 4 | 6 | 8 | 9) {
        affix::roll_auto_prefix(tables, item, group);
    }
    true
}

/// The unique and set failure paths: durability and maximum durability times `factor`, capped at
/// 0xFF, for items with durability.
fn scale_durability(tables: &ItemTables, item: &mut Item, factor: i32) {
    if has_durability(tables, item) && item.version >= 1 {
        let current = item.stat(stat::DURABILITY).wrapping_add(affix::mod_total(item, stat::DURABILITY));
        let max = item.stat(stat::MAXDURABILITY).wrapping_add(affix::mod_total(item, stat::MAXDURABILITY));
        item.set(stat::DURABILITY, (factor * current).min(0xFF));
        item.set(stat::MAXDURABILITY, (factor * max).min(0xFF));
    }
}

/// Fall back through lower qualities until normal.
fn fallback_chain(tables: &ItemTables, item: &mut Item, ctx: &mut GenContext, forced: ForcedAffixes, seed: &mut u32, chain: &[i32], units: &mut dyn ItemUnits) {
    for &q in chain {
        if fallback(tables, item, ctx, forced, seed, q, units) {
            return;
        }
    }
}

/// One fallback: clear the affixes, file index -1, the mod seed and a fresh item seed from the
/// low word captured before the first roll, the new quality, then its roll.
fn fallback(tables: &ItemTables, item: &mut Item, ctx: &mut GenContext, forced: ForcedAffixes, seed: &mut u32, q: i32, units: &mut dyn ItemUnits) -> bool {
    affix::clear_affixes(item);
    item.mod_seed = *seed;
    item.item_seed = Seed::from_initial(*seed);
    // Only an unspecified quality consumes a draw on the fresh seed.
    let _ = roll_item_quality(tables, item, ctx);
    item.quality = q;
    ctx.quality = q;
    *seed = item.item_seed.low();
    match q {
        quality::RARE => affix::generate_rare(tables, item, ctx, forced),
        quality::MAGIC => affix::roll_magic_prefix_suffix(tables, item, ctx, forced),
        quality::SUPERIOR => affix::generate_superior(tables, item, ctx),
        _ => {
            let _ = units;
            apply_normal_type_properties(tables, item, ctx, forced);
            true
        }
    }
}

/// Apply normal and special item type properties.
fn apply_normal_type_properties(tables: &ItemTables, item: &mut Item, ctx: &GenContext, forced: ForcedAffixes) {
    if item.version == 0 {
        item.unported.push("ItemApplySpecialTypeProperties (version 0)");
        return;
    }
    let class = item.class_id;
    if tables.is_charm(class) {
        affix::roll_forced_magic_affix(tables, item, forced);
    }
    if tables.is_a(class, item_type::BODY_PART) {
        item.file_index = ctx.source_class.unwrap_or(ctx.file_index);
    }
    if tables.is_a(class, item_type::PLAYER_BODY_PART) {
        item.file_index = ctx.source_class.unwrap_or(ctx.file_index);
        item.flags |= flag::BODYPART;
    }
    if tables.is_a(class, item_type::SCROLL) {
        item.suffixes[0] = affix::scroll_book_index(tables, item, true) as u16;
    }
    if tables.is_a(class, item_type::BOOK) {
        item.suffixes[0] = affix::scroll_book_index(tables, item, false) as u16;
    }
    affix::staff_mod(tables, item, ctx);
}

pub(crate) fn has_durability(tables: &ItemTables, item: &Item) -> bool {
    let row = tables.item(item.class_id).expect("item row");
    !row.no_durability() && row.durability() > 0 && item.stat(stat::MAXDURABILITY) != 0
}

/// Roll ethereal status.
fn apply_ethereal(tables: &ItemTables, item: &mut Item, ctx: &GenContext) {
    if ctx.flags & 2 != 0 {
        return;
    }
    let class = item.class_id;
    if !tables.is_a(class, item_type::WEAPON) && !tables.is_a(class, item_type::ANY_ARMOR) {
        return;
    }
    if !has_durability(tables, item) {
        return;
    }
    if matches!(item.quality, quality::LOW | quality::SET) {
        return;
    }
    if tables.item(class).expect("item row").quest() {
        return;
    }
    let ethereal = item.item_seed.draw_below(100) < 5;
    if ctx.flags & 4 != 0 || ethereal {
        apply_ethereal_bonus(tables, item);
        // Halve maximum durability here so property function 23 can apply the bonus independently.
        if has_durability(tables, item) {
            let max = item.stat(stat::MAXDURABILITY) / 2 + 1;
            item.set(stat::MAXDURABILITY, max);
            // Include the superior item's maximum durability percentage from operation 13.
            item.set(stat::DURABILITY, affix::max_durability(tables, item));
        }
    }
}

/// Apply the ethereal stat bonus.
pub(crate) fn apply_ethereal_bonus(tables: &ItemTables, item: &mut Item) {
    let class = item.class_id;
    {
        item.flags |= flag::ETHEREAL;
        if tables.is_a(class, item_type::WEAPON) {
            for id in [
                stat::MINDAMAGE,
                stat::MAXDAMAGE,
                stat::SECONDARY_MINDAMAGE,
                stat::SECONDARY_MAXDAMAGE,
                stat::ITEM_THROW_MINDAMAGE,
                stat::ITEM_THROW_MAXDAMAGE,
            ] {
                let value = item.stat(id) * 3 / 2;
                item.set(id, value);
            }
        } else {
            let value = item.stat(stat::ARMORCLASS) * 3 / 2;
            item.set(stat::ARMORCLASS, value);
        }
    }
}

/// Limit sockets by item type and level.
pub(crate) fn max_sock_count(tables: &ItemTables, item: &Item) -> u8 {
    let Some(type_row) = tables.item_type_row(item.item_type) else { return 0 };
    let gem_sockets = tables.item(item.class_id).map_or(0, |r| r.gem_sockets());
    let [s1, s25, s40] = type_row.max_sock();
    let level_max = if item.item_level <= 25 {
        s1
    } else if item.item_level <= 40 {
        s25
    } else {
        s40
    };
    gem_sockets.min(level_max)
}

/// Roll sockets during drop generation.
fn roll_socket_count(tables: &ItemTables, item: &mut Item, ctx: &GenContext) {
    if item.quality < 2 {
        return;
    }
    let row = tables.item(item.class_id).expect("item row").clone();
    if !row.has_inv() || row.stackable() {
        return;
    }
    let mut max = i32::from(max_sock_count(tables, item));
    if max == 0 {
        return;
    }
    max = match ctx.difficulty {
        0 => max.min(3),
        1 => max.min(4),
        2 => max.min(6),
        _ => max,
    };
    if max <= 0 {
        return;
    }
    if item.version < 100 && tables.is_a(item.class_id, item_type::ARMOR) {
        return;
    }
    let mut roll = item.item_seed.draw_below(100);
    if ctx.flags & flag::IGNORE != 0 {
        return;
    }
    if ctx.flags & flag::IDENTIFIED != 0 {
        roll = 0;
    }
    if roll >= 0x21 {
        return;
    }
    item.flags |= flag::SOCKETED;
    let sockets = if item.version >= 1 {
        (item.mod_seed % max as u32) as i32 + 1
    } else {
        let mut n = max.min(3);
        if tables.is_a(item.class_id, item_type::HELM) && n > 2 {
            n = 2;
        }
        n
    };
    set_socket_count(tables, item, sockets);
}

/// Roll the socket count for low, normal and superior items.
pub(crate) fn set_socket_count(tables: &ItemTables, item: &mut Item, requested: i32) {
    let row = tables.item(item.class_id).expect("item row");
    let area = u32::from(row.inv_width()) * u32::from(row.inv_height());
    if area == 0 {
        return;
    }
    let mut allowed = area.min(6) as i32;
    let cap = i32::from(max_sock_count(tables, item));
    if cap <= allowed {
        allowed = cap;
    }
    let min = requested.max(1);
    if min < allowed {
        allowed = requested.max(1);
    } else if allowed <= 0 {
        return;
    }
    item.flags |= flag::SOCKETED;
    item.set(stat::ITEM_NUMSOCKETS, allowed);
}

/// Determine the frame when the item disappears.
pub(crate) fn despawn_frame(tables: &ItemTables, item: &Item, frame: u32) -> u32 {
    let row = tables.item(item.class_id).expect("item row");
    if row.quest() {
        return 0;
    }
    if item.quality == quality::MAGIC {
        return frame.wrapping_add(30000);
    }
    if item.quality > 4 && item.quality <= 9 {
        return frame.wrapping_add(45000);
    }
    if item.item_type == item_type::GOLD {
        return frame.wrapping_add(if item.stat(stat::GOLD) > 10000 { 45000 } else { 15000 });
    }
    if tables.is_socket_filler(item.class_id) {
        return frame.wrapping_add(30000);
    }
    frame.wrapping_add(15000)
}
