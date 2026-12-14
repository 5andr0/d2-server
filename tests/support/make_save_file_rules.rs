//! Expected save bytes after loading and writing a fixture.
//!
//! The header starts zeroed. It stores 0x10 at 0x29, the class skill count at
//! 0x2a, the live level at 0x2b and all ones at 0x34. Appearance arrays start
//! at 0xff. Only the current difficulty gets an act byte.
//!
//! Skill bindings keep 12 skill bits and the 16 hotkeys also keep bit 15.
//! An item index beyond the carried list becomes zero. Loading resets quest
//! words 0..41 and restores the waypoint signature and first waypoint bit.
//! Each 16-byte waypoint record gets eight bytes of zero padding on save.

const QUEST_RECORDS: usize = 345;
const QUEST_RECORD_LEN: usize = 96;
const RESET_QUEST_WORDS: usize = 0x2a;
const WAYPOINT_ENTRIES: [usize; 3] = [641, 665, 689];

/// Live header inputs that cannot be copied directly from the fixture.
#[derive(Clone, Copy)]
pub(crate) struct LiveHeader {
    pub(crate) difficulty: usize,
    /// The saved level stat (stat 12); 0 when the stat list holds none.
    pub(crate) level: u8,
    /// An equipped head, torso or arm item keeps the loaded appearance arrays.
    pub(crate) keep_appearance: bool,
    /// Items in the loaded carried list; larger hotkey item indices are written as 0.
    pub(crate) carried_items: u16,
}

impl LiveHeader {
    pub(crate) const fn normal(level: u8) -> Self {
        Self {
            difficulty: 0,
            level,
            keep_appearance: false,
            carried_items: 0,
        }
    }
}

/// Apply the header, quest and waypoint rules to a loaded fixture image.
pub(crate) fn apply_make_save_file_rules(bytes: &mut [u8], live: LiveHeader) {
    bytes[0x10] &= 1;
    bytes[0x26..0x28].fill(0);
    bytes[0x29] = 0x10;
    bytes[0x2a] = 30; // Maximum skills per class in the fixture tables.
    bytes[0x2b] = live.level;
    bytes[0x34..0x38].fill(0xff);
    for slot in 0..20 {
        let record = 0x38 + slot * 4;
        let word = u16::from_le_bytes([bytes[record], bytes[record + 1]]);
        let kept = if slot < 16 { 0x8fff } else { 0x0fff };
        if word != 0xffff {
            bytes[record..record + 2].copy_from_slice(&(word & kept).to_le_bytes());
        }
        let index = u16::from_le_bytes([bytes[record + 2], bytes[record + 3]]);
        if index > live.carried_items {
            bytes[record + 2..record + 4].fill(0);
        }
    }
    if !live.keep_appearance {
        bytes[0x88..0xa8].fill(0xff);
    }
    let act = bytes[0xa8 + live.difficulty] & 0x7f;
    bytes[0xa8..0xab].fill(0);
    bytes[0xa8 + live.difficulty] = if act >= 5 { 0 } else { act } | 0x80;
    // Hireling flags keep only the dead bit.
    let flags = u32::from_le_bytes(bytes[0xaf..0xb3].try_into().unwrap()) & 0x0001_0000;
    bytes[0xaf..0xb3].copy_from_slice(&flags.to_le_bytes());
    bytes[0xbf..0xcf].fill(0);
    bytes[0xd0..0x14f].fill(0);
    if bytes.len() < WAYPOINT_ENTRIES[2] + 24 {
        return;
    }
    for difficulty in 0..3 {
        let start = QUEST_RECORDS + difficulty * QUEST_RECORD_LEN;
        for word in bytes[start..start + RESET_QUEST_WORDS * 2].chunks_exact_mut(2) {
            let value = u16::from_le_bytes([word[0], word[1]]);
            let mut reset = value & !((1 << 13) | (1 << 14));
            if value & (1 << 1) != 0 {
                reset |= 1 << 15;
            }
            word.copy_from_slice(&reset.to_le_bytes());
        }
    }
    for entry in WAYPOINT_ENTRIES {
        let signature = u16::from_le_bytes([bytes[entry], bytes[entry + 1]]);
        if matches!(signature, 0 | 0x101) {
            bytes[entry..entry + 16].fill(0);
        }
        bytes[entry..entry + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
        bytes[entry + 2] |= 1;
        bytes[entry + 16..entry + 24].fill(0);
    }
}

/// Loading keeps the last value per key and removes zeros. Saving writes keys
/// in order by stat ID and parameter, then the zero-padded 0x1ff terminator.
#[allow(dead_code)]
pub(crate) fn make_save_file_stats(
    block: &[u8],
    widths: impl Fn(u32) -> Option<(u32, u32)>,
) -> Vec<u8> {
    assert_eq!(&block[..2], b"gf");
    let bit = |position: usize| u32::from(block[2 + position / 8] >> (position % 8) & 1);
    let mut position = 0;
    let mut read = |bits: u32| {
        let mut value = 0;
        for shift in 0..bits {
            value |= bit(position) << shift;
            position += 1;
        }
        value
    };
    let mut stats = std::collections::BTreeMap::new();
    loop {
        let id = read(9);
        if id == 0x1ff {
            break;
        }
        let (value_bits, param_bits) = widths(id).expect("fixture stat width");
        let param = read(param_bits);
        let value = read(value_bits);
        stats.insert((id, param), (value, value_bits, param_bits));
    }
    let mut bits = Vec::new();
    let mut write = |value: u32, width: u32| {
        bits.extend((0..width).map(|shift| (value >> shift & 1) as u8));
    };
    for (&(id, param), &(value, value_bits, param_bits)) in &stats {
        if value != 0 {
            write(id, 9);
            write(param, param_bits);
            write(value, value_bits);
        }
    }
    write(0x1ff, 9);
    let mut out = b"gf".to_vec();
    out.extend(bits.chunks(8).map(|byte| {
        byte.iter()
            .enumerate()
            .fold(0_u8, |acc, (shift, &b)| acc | b << shift)
    }));
    out
}

/// CSvBits and CSvParam for the character stats in fixture saves.
#[allow(dead_code)]
pub(crate) fn vanilla_stat_width(id: u32) -> Option<(u32, u32)> {
    match id {
        0..=4 => Some((10, 0)),
        5 => Some((8, 0)),
        6..=11 => Some((21, 0)),
        12 => Some((7, 0)),
        13 => Some((32, 0)),
        14 | 15 => Some((25, 0)),
        _ => None,
    }
}

/// The flags immediately after each "JM" marker clear bit 19 and set bit 23 on disk.
#[allow(dead_code)]
pub(crate) fn disk_record(record: &[u8]) -> Vec<u8> {
    let mut record = record.to_vec();
    assert_eq!(&record[..2], b"JM");
    record[4] = record[4] & !0x08 | 0x80;
    record
}

/// The root count of the player item list, found by the skills section layout.
#[allow(dead_code)]
pub(crate) fn carried_item_count(bytes: &[u8]) -> u16 {
    skills_offset(bytes).map_or(0, |skills| {
        let at = skills + 32;
        u16::from_le_bytes([bytes[at + 2], bytes[at + 3]])
    })
}

fn skills_offset(bytes: &[u8]) -> Option<usize> {
    (765 + 4..bytes.len().saturating_sub(33))
        .find(|&at| &bytes[at..at + 2] == b"if" && &bytes[at + 32..at + 34] == b"JM")
}

/// Apply [`disk_record`] to every record of the player, corpse and hireling item lists.
/// Records are found by their "JM" prefix; the fixtures hold no socketed children.
/// The skills section is found by its layout ("if", 30 ranks, then the "JM" item list),
/// so fixtures with authored stat widths need no width table.
#[allow(dead_code)]
pub(crate) fn apply_item_disk_flags(bytes: &mut [u8]) {
    const STATS: usize = 765;
    if bytes.len() < STATS + 2 || &bytes[STATS..STATS + 2] != b"gf" {
        return;
    }
    let skills = skills_offset(bytes).expect("fixture skills section");
    let next_list = |bytes: &mut [u8], start: usize| -> usize {
        assert_eq!(&bytes[start..start + 2], b"JM");
        let count = u16::from_le_bytes([bytes[start + 2], bytes[start + 3]]);
        let mut at = start + 4;
        for _ in 0..count {
            let flagged = disk_record(&bytes[at..at + 6]);
            bytes[at..at + 6].copy_from_slice(&flagged);
            at = (at + 2..bytes.len().saturating_sub(1))
                .find(|&next| &bytes[next..next + 2] == b"JM")
                .unwrap_or(bytes.len());
        }
        at
    };
    let mut at = next_list(bytes, skills + 32);
    if at + 4 > bytes.len() || &bytes[at..at + 2] != b"JM" {
        return;
    }
    let corpses = u16::from_le_bytes([bytes[at + 2], bytes[at + 3]]);
    at += 4;
    if corpses != 0 {
        at = next_list(bytes, at + 12);
    }
    if bytes.get(at..at + 4) == Some(b"jfJM".as_slice()) {
        next_list(bytes, at + 2);
    }
}
