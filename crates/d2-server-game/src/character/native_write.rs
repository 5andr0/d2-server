//! Checkpoint a retail D2R character while retaining the rest of the parsed save.

use std::{collections::BTreeSet, io};

use d2_save::{
    d2r::{D2rSave, game_version},
    layout::{char_stats::CharStat, d2r_item_lists::DemonSection},
};
use d2_tables::SaveTables;

use super::{live_world::LiveSave, native_items, persistence::advance_title};
use crate::{item::generate::mode as item_mode, monster::live::stat, save_transfer::valid_d2r_save_size};

const STAT_END: u16 = 0x1ff;

fn invalid(message: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Write a checkpoint against the native save and live snapshot from admission.
/// Gold belongs in the stat list. Only native item snapshots can describe changes
/// to the carried, corpse and companion trees.
pub fn write_native(
    baseline: &D2rSave,
    original: &LiveSave,
    live: &LiveSave,
    difficulty: u8,
    tables: &dyn SaveTables,
) -> io::Result<Vec<u8>> {
    if difficulty >= 3 {
        return Err(invalid("invalid native save difficulty"));
    }
    if live.carried.is_some() || live.corpse.is_some() || live.pets.is_some() {
        return Err(invalid("legacy item snapshots in native save"));
    }
    let mut save = baseline.clone();
    patch_stats(&mut save, &live.stats, tables)?;
    if let Some(ranks) = &live.skills {
        if ranks.len() != usize::from(save.head.header.skills) || ranks.len() != save.skills.ranks.len() {
            return Err(invalid("native class skill count mismatch"));
        }
        save.skills.ranks.copy_from_slice(ranks);
    }
    patch_progress(&mut save, live, difficulty)?;
    native_items::apply(&mut save, original, live, tables)?;
    patch_demon(&mut save, original, live, tables)?;
    patch_bindings(&mut save, live)?;

    // The native codec also checks that the encoded fields (including padding
    // after any newly inserted stats) read back exactly.
    let bytes = save.encode_native(tables).map_err(invalid)?;
    if !valid_d2r_save_size(bytes.len()) {
        return Err(invalid(format!("native save of {} bytes exceeds the negotiated limit", bytes.len())));
    }
    Ok(bytes)
}

fn patch_stats(save: &mut D2rSave, changes: &[(u32, i32)], tables: &dyn SaveTables) -> io::Result<()> {
    let rows = &mut save.stats.stats;
    let Some((end, records)) = rows.split_last() else {
        return Err(invalid("missing native stat list"));
    };
    if end.id != STAT_END || end.param.is_some() || end.value.is_some() {
        return Err(invalid("missing native stat terminator"));
    }
    let mut seen = BTreeSet::new();
    for row in records {
        if row.id >= STAT_END || row.param.is_none() || row.value.is_none() || !seen.insert((row.id, row.param)) {
            return Err(invalid("invalid or duplicate native stat record"));
        }
    }

    let mut updated = BTreeSet::new();
    for &(id, raw) in changes {
        if id >= u32::from(STAT_END) || !updated.insert(id) {
            return Err(invalid(format!("invalid or duplicate live stat {id}")));
        }
        // The simulation carries the unsigned experience word in an i32.
        // Vitals already contain their fractional bits, including the low byte.
        let value = if id == stat::EXPERIENCE {
            raw as u32
        } else {
            u32::try_from(raw).map_err(|_| invalid(format!("negative native stat {id}")))?
        };
        if id == stat::LEVEL {
            save.head.header.level =
                u8::try_from(value).ok().filter(|&level| level != 0).ok_or_else(|| invalid("invalid native level"))?;
        }
        let id = id as u16;
        let columns = tables.stat(id).ok_or_else(|| invalid(format!("unknown native stat {id}")))?;
        if !(1..=32).contains(&columns.csv_bits)
            || columns.csv_param > 32
            || u64::from(value) >= 1u64 << columns.csv_bits
        {
            return Err(invalid(format!("stat {id} value {value} does not fit its native save fields")));
        }
        if let Some(row) = rows.iter_mut().find(|row| row.id == id && row.param == Some(0)) {
            row.value = Some(u64::from(value));
        } else if value != 0 {
            // An absent zero already has the requested value. Keep existing
            // zeros in place and append new records just before the terminator.
            rows.insert(rows.len() - 1, CharStat { id, param: Some(0), value: Some(u64::from(value)) });
        }
    }
    Ok(())
}

fn patch_progress(save: &mut D2rSave, live: &LiveSave, difficulty: u8) -> io::Result<()> {
    let index = usize::from(difficulty);
    let expansion = save.expansion();
    let head = &mut save.head;
    let header = &mut head.header;
    if live.progression > 0x1f {
        return Err(invalid("native title exceeds five bits"));
    }
    header.progression = advance_title(header.progression, live.progression);
    if live.died {
        header.status |= 0x08;
    }
    if let Some(seed) = live.init_seed {
        header.map_seed = seed;
    }
    if let Some(act) = live.act {
        if act >= 5 || (act == 4 && !expansion) || header.town.len() != 3 {
            return Err(invalid("invalid native town or act"));
        }
        for town in &mut header.town {
            *town &= 0x7f;
        }
        header.town[index] = act | 0x80;
    }
    if let Some((bank, words)) = &live.quests {
        let record = head
            .quests
            .records
            .get_mut(index)
            .filter(|r| *bank == difficulty && r.words.len() == words.len())
            .ok_or_else(|| invalid("invalid native quest bank"))?;
        record.words.copy_from_slice(words);
    }
    if let Some((bank, words)) = &live.waypoints {
        let record = head
            .waypoints
            .records
            .get_mut(index)
            .filter(|r| *bank == difficulty && words[0] == 0x102 && r.history.len() == words.len())
            .ok_or_else(|| invalid("invalid native waypoint bank"))?;
        record.history.copy_from_slice(words);
    }
    if let Some(banks) = live.intro {
        let intro = &mut head.intro;
        let (Some(first), Some(second)) = (intro.quest_intro.get_mut(index), intro.npc_intro.get_mut(index)) else {
            return Err(invalid("missing native introduction bank"));
        };
        if banks.difficulty != difficulty || first.len() != 8 || second.len() != 8 {
            return Err(invalid("invalid native introduction bank"));
        }
        first.copy_from_slice(&banks.spoken.to_le_bytes());
        second.copy_from_slice(&banks.intro2.to_le_bytes());
    }
    Ok(())
}

fn patch_demon(save: &mut D2rSave, original: &LiveSave, live: &LiveSave, tables: &dyn SaveTables) -> io::Result<()> {
    let Some(bound) = &live.bound_demon else {
        return Ok(());
    };
    if save.game_version() != game_version::WARLOCK || save.class() != 7 {
        if bound.is_some() {
            return Err(invalid("bound demon requires an edition 3 Warlock save"));
        }
        return Ok(());
    }
    let tail = save.items.tail.as_mut().ok_or_else(|| invalid("missing native expansion tail"))?;
    match bound {
        Some(demon) => {
            if original.bound_demon.as_ref() == Some(bound)
                && tail.demon.as_ref().is_some_and(|section| section.present == 1 && section.demon.is_some())
            {
                return Ok(());
            }
            tail.demon = Some(DemonSection {
                section_version: 1,
                present: 1,
                padding: 0,
                demon: Some(demon.to_d2s(tables)?),
            });
        }
        None => {
            // An unrecognized imported pet was never part of the live roster.
            // Only a transition from a restored pet to an empty roster clears it.
            if original.bound_demon == Some(None) {
                return Ok(());
            }
            if tail.demon.as_ref().is_none_or(|section| section.present != 0 || section.demon.is_some()) {
                tail.demon = Some(DemonSection { section_version: 1, present: 0, padding: 0, demon: None });
            }
        }
    }
    Ok(())
}

fn patch_bindings(save: &mut D2rSave, live: &LiveSave) -> io::Result<()> {
    use crate::item::equip::body;

    let header = &mut save.head.header;
    // The snapshot puts the primary arm first. An unchanged player list retains
    // the upload's order instead. Only the two active arms can trade indices.
    let carried = save.items.player.items.iter().filter(|root| root.item.mode != item_mode::CURSOR);
    let count = u16::try_from(carried.clone().count()).map_err(invalid)?;
    let mut arms = (1..=count).zip(carried).filter_map(|(index, root)| {
        let loc = root.item.stored.as_ref()?.body_loc;
        (root.item.mode == item_mode::EQUIPMENT && matches!(loc, body::RIGHT_ARM | body::LEFT_ARM))
            .then_some((index, loc))
    });
    let reversed = match (arms.next(), arms.next()) {
        (Some((a, _)), Some((b, loc))) if live.native_first_arm == Some(loc) => Some((a, b)),
        _ => None,
    };
    let owner = |index| match reversed {
        Some((a, b)) if index == a => b,
        Some((a, b)) if index == b => a,
        _ => index,
    };
    if let Some(hands) = live.hands {
        if header.selected_skills.len() != hands.selections.len() {
            return Err(invalid("invalid native hand count"));
        }
        header.weapon_switch = (header.weapon_switch & !1) | u32::from(hands.swapped);
        for (slot, hand) in header.selected_skills.iter_mut().zip(hands.selections) {
            slot.skill = match hand.skill {
                -1 if hand.item.is_none() => u16::MAX,
                0..=65534 => hand.skill as u16,
                _ => return Err(invalid("invalid native hand skill")),
            };
            slot.item_index = owner(hand.item.unwrap_or(0));
            if hand.item == Some(0) || slot.item_index > count {
                return Err(invalid("invalid native hand item index"));
            }
        }
    }
    if let Some(image) = &live.hotkeys {
        let (keys, remainder) = image.as_chunks::<4>();
        if !remainder.is_empty() || header.skill_keys.len() != keys.len() {
            return Err(invalid("invalid native hotkey count"));
        }
        for (slot, &[lo, hi, item_lo, item_hi]) in header.skill_keys.iter_mut().zip(keys) {
            slot.skill = u16::from_le_bytes([lo, hi]);
            slot.key = owner(u16::from_le_bytes([item_lo, item_hi]));
            if slot.key > count || (slot.skill == u16::MAX && slot.key != 0) {
                return Err(invalid("invalid native hotkey item index"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
