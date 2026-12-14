use std::time::{SystemTime, UNIX_EPOCH};

use d2_save::{save_header::{SaveHeader, checksum}, save_sections::{CountedCharacterSections, STATS_OFFSET}};

#[path = "make_save_file_rules.rs"]
mod make_save_file_rules;

pub(super) const TABLE: &str = concat!(
    "ID\tStat\tCSvBits\tCSvParam\tSaved\tCSvSigned\tSave Bits\tSave Add\tSave Param Bits\tSend Bits\tSend Param Bits\tSigned\tValShift\tfMin\tfCallback\top\top stat1\top stat2\top stat3\n",
    "0\tstrength\t10\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t\n",
    "4\tstatpts\t5\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t\n",
    "172\talignment\t0\t0\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\t0\t\t\t\n",
);

// LSB-first: 9-bit ID 4, 5-bit balance, 9-bit ID 0, 10-bit Strength, 9-bit
// terminator. The last six padding bits carry a nonzero preservation witness.
pub(super) const FUNDED: &[u8] = b"gf\x04\x04\x00\x7f\xfe\xa7";
pub(super) const AFTER_ONE: &[u8] = b"gf\x04\x02\x80\x7f\xfe\xa7";
#[allow(dead_code)]
pub(super) const AFTER_TWO: &[u8] = b"gf\x04\x00\x00\x80\xfe\xa7";
pub(super) const POINT: [u8; 3] = [0x3a, 0, 0];
pub(super) const FIRST_PAIR: &[u8] = &[0x1e, 0, 0xff, 0, 0x1d, 4, 1];
pub(super) const SECOND_PAIR: &[u8] = &[0x1e, 0, 0, 1, 0x1d, 4, 0];

pub(super) fn with_stats(mut save: Vec<u8>, block: &[u8]) -> Vec<u8> {
    let empty = STATS_OFFSET..STATS_OFFSET + 4;
    assert_eq!(&save[empty.clone()], b"gf\xff\x01");
    save.splice(empty, block.iter().copied());
    save[0x30..0x38].copy_from_slice(&[0x11, 0, 0, 0, 0x78, 0x56, 0x34, 0x12]);
    let size = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
    save
}

pub(super) fn widths(id: u32) -> Option<(u32, u32)> {
    match id {
        0 => Some((10, 0)),
        4 => Some((5, 0)),
        _ => None,
    }
}

/// Expected save after replacing the stat list with `expected_stats`.
/// The live level defaults to zero because these fixtures omit the level stat.
#[track_caller]
pub(super) fn assert_snapshot(
    written: &[u8],
    input: &[u8],
    expected_stats: &[u8],
    before: SystemTime,
    after: SystemTime,
) {
    let stamp = u32::from_le_bytes(written[0x30..0x34].try_into().unwrap());
    let seconds = |t: SystemTime| t.duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert!((seconds(before)..=seconds(after)).contains(&u64::from(stamp)));
    let mut expected = input.to_vec();
    let stats = make_save_file_rules::make_save_file_stats(expected_stats, widths);
    expected.splice(
        STATS_OFFSET..STATS_OFFSET + expected_stats.len(),
        stats.iter().copied(),
    );
    expected[0x30..0x34].copy_from_slice(&stamp.to_le_bytes());
    make_save_file_rules::apply_make_save_file_rules(
        &mut expected,
        make_save_file_rules::LiveHeader::normal(0),
    );
    let size = u32::try_from(expected.len()).unwrap();
    expected[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(&expected);
    expected[12..16].copy_from_slice(&sum.to_le_bytes());
    assert_eq!(
        SaveHeader::parse(written).unwrap(),
        SaveHeader::parse(&expected).unwrap()
    );
    assert_eq!(written, expected);
}

pub(super) fn assert_totals(save: &[u8], strength: u32, points: u32) {
    let sections = CountedCharacterSections::parse(save, widths).unwrap();
    // Fixture inputs list the balance first; written files use key order and omit zeros.
    let mut stats: Vec<_> = sections
        .stats
        .iter()
        .filter(|s| s.value != 0)
        .map(|s| (s.id, s.param, s.value))
        .collect();
    stats.sort_unstable();
    let mut expected = vec![(0, 0, strength)];
    if points != 0 {
        expected.push((4, 0, points));
    }
    assert_eq!(stats, expected);
}
