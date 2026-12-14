//! Quest pickup rules and duplicate checks across carried items and owned corpses.

use super::drop::quality;
use super::generate::Item;
use super::tables::{ItemTables, i16_at, u16_at};

/// Skip trade grid 1 when checking for duplicates.
const PAGE_TRADE: u8 = 1;

pub(crate) mod quest {
    pub(crate) const TOOLS_OF_THE_TRADE: usize = 3;
    pub(crate) const THE_SEARCH_FOR_CAIN: usize = 4;
    pub(crate) const RADAMENTS_LAIR: usize = 9;
    pub(crate) const THE_HORADRIC_STAFF: usize = 10;
    pub(crate) const KHALIMS_WILL: usize = 18;
    pub(crate) const BLADE_OF_THE_OLD_RELIGION: usize = 19;
    pub(crate) const THE_GOLDEN_BIRD: usize = 20;
    pub(crate) const HELLS_FORGE: usize = 27;
    pub(crate) const PRISON_OF_ICE: usize = 37;
}

mod state {
    pub(super) const COMPLETED: u32 = 0;
    pub(super) const STEP_5: u32 = 5;
    pub(super) const STEP_7: u32 = 7;
    pub(super) const STEP_8: u32 = 8;
}

/// Map internal quest IDs to item quest values.
const PICKUP_RULES: [(usize, u8); 4] =
    [(quest::TOOLS_OF_THE_TRADE, 0x4), (quest::KHALIMS_WILL, 0x11), (quest::BLADE_OF_THE_OLD_RELIGION, 0x12), (quest::HELLS_FORGE, 0x19)];

const fn code(c: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*c)
}

/// Code pairs that count as duplicates in either direction.
const SAME_ITEM_PAIRS: [(u32, u32); 5] = [
    (code(b"j34 "), code(b"g34 ")),
    (code(b"bks "), code(b"bkd ")),
    (code(b"d33 "), code(b"g33 ")),
    (code(b"hst "), code(b"msf ")),
    (code(b"hst "), code(b"vip ")),
];
/// Equivalent quest item codes.
const CODE_PAIRS: [(u32, u32); 4] = [
    (code(b"qf2 "), code(b"qf1 ")),
    (code(b"qf2 "), code(b"qhr ")),
    (code(b"qf2 "), code(b"qey ")),
    (code(b"qf2 "), code(b"qbr ")),
];

/// Read one quest state bit.
pub(crate) fn quest_state(record: &[u16], quest: usize, state: u32) -> bool {
    record.get(quest).is_some_and(|word| word >> state & 1 != 0)
}

/// Legacy uniques use the flagged row's index. Native uniques can share
/// a nonzero restriction number across several distinct rows.
fn carry_one_unique(tables: &ItemTables, index: i32) -> i32 {
    if index < 0 {
        return -1;
    }
    match tables.uniques.get(index as usize) {
        Some(row) if tables.is_native() => match u16_at(&row.row, 0x32) {
            0 => -1,
            group => i32::from(group),
        },
        Some(row) if row.row.get(0x2C).is_some_and(|b| b & 4 != 0) => i32::from(i16_at(&row.row, 0)),
        _ => -1,
    }
}

/// A named output has a known unique row even before an item unit is allocated.
pub(super) fn conflicts_with_unique(tables: &ItemTables, index: i32, other: &Item) -> bool {
    if other.page == PAGE_TRADE || other.quality != quality::UNIQUE {
        return false;
    }
    let key = carry_one_unique(tables, index);
    let other_key = if tables.is_native() { carry_one_unique(tables, other.file_index) } else { other.file_index };
    key >= 0 && key == other_key
}

/// Check whether two codes identify equivalent quest items.
fn code_pair(other: u32, inv: u32, a: u32, b: u32) -> bool {
    (other == a && inv == b) || (other == b && inv == a)
}

/// Scan carried items in inventory order until reaching the candidate itself.
pub(crate) fn duplicate_quest_item(tables: &ItemTables, item: &Item, carried: &[Item]) -> bool {
    let Some(own) = tables.item(item.class_id) else { return false };
    let (own_quest, own_code) = (own.quest_id(), own.code());
    for other in carried {
        if other.guid == item.guid {
            break;
        }
        let page = other.page;
        if item.quality == quality::UNIQUE && conflicts_with_unique(tables, item.file_index, other) {
            return true;
        }
        let Some(row) = tables.item(other.class_id) else { continue };
        if row.quest_id() == 0 || page == PAGE_TRADE || row.quest_id() != own_quest {
            continue;
        }
        let inv = row.code();
        if own_code == inv {
            return true;
        }
        if SAME_ITEM_PAIRS.iter().any(|&(a, b)| (own_code == a && inv == b) || (own_code == b && inv == a)) {
            return true;
        }
        if CODE_PAIRS.iter().any(|&(a, b)| code_pair(own_code, inv, a, b)) {
            return true;
        }
    }
    false
}

/// Result of the pickup eligibility checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Pickable {
    Yes,
    No,
}

/// Check current difficulty quest bits, carried items and every corpse belonging to the player.
pub(crate) fn check_if_pickable(
    tables: &ItemTables,
    item: &Item,
    carried: &[Item],
    record: &[u16],
    corpses: &[&[Item]],
) -> Pickable {
    let Some(row) = tables.item(item.class_id) else { return Pickable::No };
    if item.quality == quality::UNIQUE && carry_one_unique(tables, item.file_index) >= 0 && duplicate_quest_item(tables, item, carried) {
        return Pickable::No;
    }
    let bquest = row.quest_id();
    if bquest == 0 {
        return Pickable::Yes;
    }
    let item_code = row.code();
    let has = |q: usize, s: u32| quest_state(record, q, s);
    if item_code == code(b"ass ") {
        if !has(quest::RADAMENTS_LAIR, state::STEP_5) {
            return Pickable::No;
        }
    } else if item_code == code(b"j34 ") {
        if has(quest::THE_GOLDEN_BIRD, state::COMPLETED) {
            return Pickable::No;
        }
    } else if item_code == code(b"xyz ") {
        if !has(quest::THE_GOLDEN_BIRD, state::STEP_5) {
            return Pickable::No;
        }
    } else if item_code == code(b"g33 ") {
        if has(quest::BLADE_OF_THE_OLD_RELIGION, state::STEP_7) || has(quest::BLADE_OF_THE_OLD_RELIGION, state::STEP_8) {
            return Pickable::No;
        }
    } else if item_code == code(b"tr2 ") && (!has(quest::PRISON_OF_ICE, state::STEP_8) || has(quest::PRISON_OF_ICE, state::STEP_7)) {
        return Pickable::No;
    }
    // Convert the item quest value to a zero-based quest ID.
    let quest_index = i32::from(bquest) - 1;
    if quest_index == quest::RADAMENTS_LAIR as i32 {
        if has(quest::THE_HORADRIC_STAFF, state::COMPLETED) && item_code != code(b"box ") {
            return Pickable::No;
        }
    } else if quest_index == quest::THE_SEARCH_FOR_CAIN as i32 {
        if has(quest::THE_SEARCH_FOR_CAIN, state::COMPLETED) && item_code != code(b"leg ") {
            return Pickable::No;
        }
    } else if PICKUP_RULES.iter().any(|&(q, bit)| bquest == bit && has(q, state::COMPLETED)) {
        return Pickable::No;
    }
    if duplicate_quest_item(tables, item, carried) {
        return Pickable::No;
    }
    // Reject quest items already present on any of the player's corpses.
    if corpses.iter().any(|corpse| duplicate_quest_item(tables, item, corpse)) {
        return Pickable::No;
    }
    Pickable::Yes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quest_state_reads_bit_quest_times_16_plus_state() {
        let mut record = vec![0u16; 41];
        record[quest::THE_GOLDEN_BIRD] = 1 << 5;
        assert!(quest_state(&record, quest::THE_GOLDEN_BIRD, state::STEP_5));
        assert!(!quest_state(&record, quest::THE_GOLDEN_BIRD, state::COMPLETED));
        assert!(!quest_state(&[], quest::THE_GOLDEN_BIRD, state::STEP_5));
    }

    #[test]
    fn code_pairs_match_both_ways() {
        assert!(code_pair(code(b"qf2 "), code(b"qey "), code(b"qf2 "), code(b"qey ")));
        assert!(code_pair(code(b"qey "), code(b"qf2 "), code(b"qf2 "), code(b"qey ")));
        assert!(!code_pair(code(b"qey "), code(b"qbr "), code(b"qf2 "), code(b"qey ")));
    }
}
