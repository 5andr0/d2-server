//! Project live item units to the shared item model. Keep the parsed native fields on the
//! unit itself because transfers and room retirement can replace both owner and GUID.

use std::sync::Arc;

use d2_items::item_codec::{Ear, Extended, Item as Model, NormalData, Quality, Stat, grouped};
use d2_save::character::SavedItem;

use super::{
    affix,
    drop::quality,
    generate::{Item, flag, mode, stat},
    pickup::END_OF_UPDATE_CLEARED_FLAGS,
    runeword,
    tables::{ItemTables, item_type},
};

#[derive(Debug)]
pub(crate) struct Origin {
    saved: SavedItem,
    initial: Model,
}

/// Preserve input order for item skill indices. Put the cursor last so storage cannot
/// displace it on reload and place the primary arm first when both arms are occupied.
pub(crate) fn ordered(items: &[Item], primary: Option<u32>) -> Vec<Item> {
    let mut out = items.to_vec();
    out.sort_by_key(|item| item.mode == mode::CURSOR);
    let mut arms = out.iter().enumerate().filter(|(_, item)| item.mode == mode::EQUIPMENT && matches!(item.body_loc, 4 | 5));
    if let (Some((a, _)), Some((b, second))) = (arms.next(), arms.next())
        && Some(second.guid) == primary
    {
        out.swap(a, b);
    }
    out
}

/// Installation is one to one. In particular a rejected placement must never shift the
/// remaining metadata onto the next item, even if it has the same base code.
pub(crate) fn bind(tables: &ItemTables, items: &mut [Item], records: &[SavedItem]) -> Result<(), String> {
    if items.len() != records.len() {
        return Err("native item placement lost a root or socket filler".into());
    }
    for (item, record) in items.iter_mut().zip(records) {
        if item.code.to_le_bytes() != record.item.code || u32::from(item.version) != record.item.format {
            return Err("native item placement changed the base or format".into());
        }
        bind(tables, &mut item.socketed, &record.socketed)?;
        let initial = project(tables, item)?;
        if initial.ext.is_some() != record.item.ext.is_some() {
            return Err("native compact flag disagrees with item base".into());
        }
        if record.item.quest_diff.is_some_and(|value| initial.quest_diff != Some(value)) {
            return Err("native quest difficulty exceeds the live representation".into());
        }
        if let Some(ext) = &record.item.ext {
            for list in &ext.lists {
                let mut partners: &[u32] = &[];
                for stat in list {
                    let row = tables.stat_save.get(stat.id as usize).ok_or("missing native item stat")?;
                    let shift = if partners.contains(&stat.id) {
                        0
                    } else {
                        partners = grouped(stat.id);
                        row.val_shift & 31
                    };
                    let value = stat.value as i32;
                    if stat.param > u32::from(u16::MAX)
                        || row.save_bits == 0
                        || (value << shift) >> shift != value
                        || (row.save_bits != 32 && i64::from(value) != stat.value)
                    {
                        return Err(format!("native item stat {} exceeds the live representation", stat.id));
                    }
                }
            }
        }
        let saved = SavedItem { item: record.item.clone(), pad_bits: record.pad_bits, d2r: record.d2r.clone(), socketed: Vec::new() };
        item.native = Some(Arc::new(Origin { saved, initial }));
    }
    Ok(())
}

/// Restore the exact input representation of fields left untouched by the game. E.g. a
/// zero quantity can be either absent or explicitly present, and stat lists have file order.
fn preserve(item: &mut Model, initial: &Model, saved: &Model) {
    if item.code != initial.code {
        return;
    }
    macro_rules! unchanged {
        ($now:ident, $before:ident, $raw:ident, $($field:ident),+) => {
            $(if $now.$field == $before.$field {
                $now.$field = $raw.$field.clone();
            })+
        };
    }
    let changed = item.flags ^ initial.flags;
    item.flags = (saved.flags & !changed) | (item.flags & changed);
    if (item.mode, item.page, item.body_loc, item.x, item.y, item.ground)
        == (initial.mode, initial.page, initial.body_loc, initial.x, initial.y, initial.ground)
    {
        item.mode = saved.mode;
        item.page = saved.page;
        item.body_loc = saved.body_loc;
        item.x = saved.x;
        item.y = saved.y;
        item.ground = saved.ground;
    }
    unchanged!(item, initial, saved, ear, gold, quest_diff, name);
    if let (Some(now), Some(before), Some(raw)) = (&mut item.ext, &initial.ext, &saved.ext) {
        unchanged!(now, before, raw, quality, gfx, auto_affix, runeword, defense, max_dur, cur_dur, gold, quantity, sockets);
        if now.set_mask == before.set_mask && now.runeword.is_some() == before.runeword.is_some() {
            for ((list, old), original) in now.lists.iter_mut().zip(&before.lists).zip(&raw.lists) {
                if list == old {
                    list.clone_from(original);
                }
            }
        }
    }
}

pub(crate) fn snapshot(tables: &ItemTables, item: &Item) -> Result<SavedItem, String> {
    let mut model = project(tables, item)?;
    let (pad_bits, d2r) = match &item.native {
        Some(origin) => {
            preserve(&mut model, &origin.initial, &origin.saved.item);
            (origin.saved.pad_bits, origin.saved.d2r.clone())
        }
        None => (0, Default::default()),
    };
    let socketed = item
        .socketed
        .iter()
        .map(|child| {
            if child.mode != mode::SOCKETED || !child.socketed.is_empty() {
                return Err("invalid or nested native socket filler".into());
            }
            snapshot(tables, child)
        })
        .collect::<Result<_, String>>()?;
    Ok(SavedItem { item: model, pad_bits, d2r, socketed })
}

fn project(tables: &ItemTables, item: &Item) -> Result<Model, String> {
    let row = tables.item(item.class_id).ok_or("missing native item base")?;
    if item.code != row.code() || item.named.realm != (0, 0) || !item.unported.is_empty() {
        return Err(format!("invalid or incomplete native item {}", item.guid));
    }
    let mut flags = (item.flags & !(END_OF_UPDATE_CLEARED_FLAGS | flag::SERVER)) | flag::SAVED;
    if row.compact_save() {
        flags |= flag::COMPACT;
    }
    let compact = flags & flag::COMPACT != 0;
    // A picked-up item keeps its ground position until the owner is told, and no save field can hold it.
    let (x, y) = if item.mode == mode::CURSOR { (0, 0) } else { (item.pos.0 as u32, item.pos.1 as u32) };
    let ground = matches!(item.mode, mode::GROUND | mode::DROPPED);
    let ear = (flags & flag::BODYPART != 0).then(|| Ear {
        class: item.file_index as u32,
        level: u32::from(item.named.ear_level),
        name: item.named.name.clone(),
    });
    let gold = tables.is_a(item.class_id, item_type::GOLD).then(|| {
        let value = item.stat(stat::GOLD) as u32;
        (u32::from(value >= 4096), value)
    });
    let quest_diff = if compact && row.quest() && row.quest_diff_check() {
        Some(unshift(tables, stat::QUESTITEMDIFFICULTY, item.stat(stat::QUESTITEMDIFFICULTY))?)
    } else {
        None
    };
    let ext = if compact {
        if !item.socketed.is_empty() || item.stat(stat::QUANTITY) != 0 {
            return Err("compact native item cannot carry sockets or a live quantity".into());
        }
        None
    } else {
        Some(extended(tables, item, gold)?)
    };
    Ok(Model {
        flags,
        format: u32::from(item.version),
        mode: u32::from(item.mode),
        ground: ground.then_some((x, y)),
        body_loc: if ground { 0 } else { u32::from(item.body_loc) },
        x: if ground { 0 } else { x },
        y: if ground { 0 } else { y },
        page: if ground { 0 } else { u32::from(item.page.wrapping_add(1)) },
        ear,
        code: row.code_bytes(),
        gold: if compact { gold } else { None },
        quest_diff,
        name: (flags & flag::PLAYERNAME != 0).then(|| item.named.name.clone()),
        realm: None,
        ext,
        socketed: Vec::new(),
    })
}

fn extended(tables: &ItemTables, item: &Item, gold: Option<(u32, u32)>) -> Result<Extended, String> {
    let row = tables.item(item.class_id).ok_or("missing item base")?;
    let armor = tables.is_a(item.class_id, item_type::ANY_ARMOR);
    let durable = armor || tables.is_a(item.class_id, item_type::WEAPON);
    let max = item.stat(stat::MAXDURABILITY);
    let sockets = (item.flags & flag::SOCKETED != 0).then(|| item.stat(stat::ITEM_NUMSOCKETS) as u32);
    if item.socketed.len() > sockets.unwrap_or(0) as usize || item.socketed.len() > 7 {
        return Err("too many native socket fillers".into());
    }
    let runeword = if item.flags & flag::RUNEWORD != 0 {
        Some(u32::from(runeword::calculate_runeword(tables, item).ok_or("unknown native runeword")?.string_id))
    } else {
        None
    };
    let mut lists = vec![stats(tables, item, affix::get_stat_list(item, 0, 0x40))?];
    let mut set_mask = None;
    if item.quality == quality::SET {
        let mut mask = 0;
        for (i, &state) in affix::SET_STATES.iter().enumerate() {
            let at = affix::get_stat_list(item, state, 0x2040).or_else(|| affix::get_stat_list(item, state, 0x40));
            if at.is_some() {
                mask |= 1 << i;
                lists.push(stats(tables, item, at)?);
            }
        }
        set_mask = Some(mask);
    }
    if runeword.is_some() {
        lists.push(stats(tables, item, affix::find_list(item, runeword::STATE_RUNEWORD, 0x40))?);
    }
    let gfx = tables.item_type_row(item.item_type).is_some_and(|t| t.var_inv_gfx() != 0);
    let quantity = item.stat(stat::QUANTITY);
    Ok(Extended {
        n_socketed: item.socketed.len() as u32,
        seed: item.init_seed,
        ilvl: item.item_level as u32,
        quality: quality_data(tables, item)?,
        gfx: (gfx || item.variant != 0).then_some(u32::from(item.variant)),
        auto_affix: (item.auto_magic != 0).then(|| affix_id(item.auto_magic, tables.affix.automagic_start)),
        runeword,
        defense: armor.then(|| fitted(tables, stat::ARMORCLASS, item.stat(stat::ARMORCLASS))),
        max_dur: durable.then_some(fitted(tables, stat::MAXDURABILITY, max)),
        cur_dur: (durable && max != 0).then(|| fitted(tables, stat::DURABILITY, item.stat(stat::DURABILITY))),
        gold,
        quantity: (row.stackable() || quantity != 0).then_some(quantity as u32),
        sockets,
        set_mask,
        lists,
    })
}

fn affix_id(id: u16, start: usize) -> u32 {
    if usize::from(id) > start { (usize::from(id) - start) as u32 } else { u32::from(id) }
}

fn quality_data(tables: &ItemTables, item: &Item) -> Result<Quality, String> {
    let prefix = |id| affix_id(id, tables.affix.prefix_start);
    let is = |kind| tables.is_a(item.class_id, kind);
    let index = if item.file_index == -1 { 0xfff } else { item.file_index as u32 };
    let name1 = u32::from(item.rare_prefix);
    let name2 = u32::from(item.rare_suffix);
    let p = prefix(item.prefixes[0]);
    let suffix = u32::from(item.suffixes[0]);
    Ok(match item.quality {
        quality::LOW => Quality::Low(index),
        quality::SUPERIOR => Quality::Superior(index),
        quality::NORMAL => Quality::Normal(NormalData {
            charm: is(item_type::CHARM).then_some(if p != 0 { (1, p) } else { (0, suffix) }),
            body_part: (is(item_type::BODY_PART) && !is(item_type::PLAYER_BODY_PART)).then_some(index),
            scroll: (is(item_type::SCROLL) || is(item_type::BOOK)).then_some(suffix),
        }),
        quality::MAGIC => Quality::Magic { prefix: p, suffix },
        quality::SET => Quality::Set(index),
        quality::UNIQUE => Quality::Unique(index),
        quality::RARE | quality::CRAFTED => {
            let affixes = std::array::from_fn(|i| {
                let id = if i % 2 == 0 { prefix(item.prefixes[i / 2]) } else { u32::from(item.suffixes[i / 2]) };
                (id != 0).then_some(id)
            });
            if item.quality == quality::RARE { Quality::Rare { name1, name2, affixes } } else { Quality::Crafted { name1, name2, affixes } }
        }
        9 => Quality::Tempered { name1, name2 },
        _ => return Err(format!("unsupported native item quality {}", item.quality)),
    })
}

fn unshift(tables: &ItemTables, id: u32, value: i32) -> Result<i64, String> {
    let row = tables.stat_save.get(id as usize).ok_or("missing native stat row")?;
    let shift = row.val_shift & 31;
    if (value >> shift) << shift != value {
        return Err(format!("native item stat {id} loses precision"));
    }
    Ok(i64::from(value >> shift))
}

/// A stat value as its field stores it.
fn fitted(tables: &ItemTables, id: u32, value: i32) -> i64 {
    let stored = tables.stat_save.get(id as usize).map_or(value, |save| save.fit(value));
    if stored != value {
        use std::{collections::BTreeSet, io::Write, sync::Mutex};
        // Report each narrow field once, even when the same item is checkpointed repeatedly.
        static REPORTED: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());
        if REPORTED.lock().is_ok_and(|mut seen| seen.insert(id)) {
            let _ = writeln!(std::io::stderr(), "native item stat {id} needs a wider field for {value}, saving {stored}");
        }
    }
    i64::from(stored)
}

fn stats(tables: &ItemTables, item: &Item, index: Option<usize>) -> Result<Vec<Stat>, String> {
    let mut out = Vec::new();
    let Some(index) = index else { return Ok(out) };
    let list = &item.mods[index];
    let mut partners = Vec::new();
    for &(key, value) in &list.stats {
        let (id, param) = (key >> 16, key & 0xffff);
        if param == 0 && partners.contains(&id) {
            continue;
        }
        let row = tables.stat_save.get(id as usize).ok_or("missing native item stat")?;
        if row.save_bits == 0 {
            continue;
        }
        let mut value = fitted(tables, id, unshift(tables, id, value)? as i32);
        if row.save_bits == 32 {
            value = i64::from((value as i32).wrapping_add(row.save_add) as u32) - i64::from(row.save_add);
        }
        out.push(Stat { id, param, value });
        for &partner in grouped(id) {
            partners.push(partner);
            out.push(Stat { id: partner, param: 0, value: fitted(tables, partner, list.get(partner, 0)) });
        }
    }
    Ok(out)
}
