//! The Scroll of Resistance grants one bonus per difficulty. Only the current quest
//! record changes during play, so retain the other two difficulties' contribution.

use crate::{
    monster::states::{Expire, StatList},
    quest::{Record, a5q3, get, qs, real},
};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

const RESISTANCES: [u8; 4] = [39, 41, 43, 45];

pub(crate) fn other_difficulties(banks: &[Record; 3], current: usize) -> u8 {
    let mut records = banks.each_ref();
    records[current] = &[0; 48];
    a5q3::bonus_resistances(records).unwrap_or_default() as u8
}

pub(crate) fn on_join(expansion: bool, other: u8, current: &Record) -> u8 {
    if !expansion {
        return 0;
    }
    if get(current, real::PRISON_OF_ICE, qs::STEP7) {
        other + a5q3::RESISTANCE_PER_SCROLL
    } else {
        other
    }
}

/// Each application attaches a new list for the entire earned bonus. The owner sees
/// this list's values even when a previous list is still contributing in this game.
pub(crate) fn grant(guid: u32, value: u8) -> (StatList, [ServerMessage; 4]) {
    let mut list = StatList::new(0, 0, u32::from(super::pickup::UNIT_PLAYER), guid);
    list.expire = Expire::NoCallback;
    let updates = RESISTANCES.map(|stat| {
        list.set_stat(u32::from(stat), i32::from(value), 0);
        ServerMessage::StatByte(s2c::StatByte { stat, value })
    });
    (list, updates)
}

#[test]
fn resistance_scroll_counts_only_used_scrolls_in_expansion_games_on_join() {
    for mask in 0u8..8 {
        let mut banks = [[0; 48]; 3];
        for (i, bank) in banks.iter_mut().enumerate() {
            bank[36] = 1 << 7;
            bank[37] = 0xff7f | (u16::from((mask >> i) & 1) << 7);
            bank[38] = 1 << 7;
        }
        for (i, current) in banks.iter().enumerate() {
            let other = other_difficulties(&banks, i);
            assert_eq!(on_join(true, other, current), mask.count_ones() as u8 * 10);
            assert_eq!(on_join(false, other, current), 0);
        }
    }
}
