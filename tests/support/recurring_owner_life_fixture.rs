use d2_save::{save_header::checksum, save_sections::{CharStat, STATS_OFFSET, encode_stats}};

pub(super) const FIRST_DELAY: u64 = 3;
pub(super) const PERIOD: u64 = 4;
pub(super) const WHOLE_GAIN: u32 = 0x0200;
pub(super) const FRACTION_GAIN: u32 = 0x0180;
pub(super) const START_LIFE: u32 = 0x0500;
pub(super) const WHOLE_MAX: u32 = 0x0800;
pub(super) const FRACTION_MAX: u32 = 0x0680;

// 0x95, LSB-first life, mana 17 and stamina 23 (15 bits each), then
// [99, 145] (16 bits each), zero path offsets and zero padding.
pub(super) const LIFE_7: &[u8] = &[0x95, 7, 0x80, 8, 0xc0, 5, 0x60, 0x0c, 0x20, 0x12, 0, 0, 0];
pub(super) const LIFE_8: &[u8] = &[0x95, 8, 0x80, 8, 0xc0, 5, 0x60, 0x0c, 0x20, 0x12, 0, 0, 0];
// StatWord, id 6, entire Q8 life value.
pub(super) const FRACTIONAL: &[u8] = &[0x1e, 6, 0x80, 6];

pub(super) fn with_life_stats(mut save: Vec<u8>, current: u32, max: u32) -> Vec<u8> {
    // All maxima precede their currents. Saved stamina 2 differs from the
    // authoritative effective maximum 23.
    let stats = [
        (7, max),
        (9, 20 << 8),
        (11, 23 << 8),
        (6, current),
        (8, 17 << 8),
        (10, 2 << 8),
    ]
    .map(|(id, value)| CharStat {
        id,
        param: 0,
        value,
    });
    let encoded = encode_stats(&stats, |id| (6..=11).contains(&id).then_some((21, 0))).unwrap();
    let empty = STATS_OFFSET..STATS_OFFSET + 4;
    assert_eq!(&save[empty.clone()], b"gf\xff\x01");
    save.splice(empty, encoded);
    let len = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&len.to_le_bytes());
    let seal = checksum(&save);
    save[12..16].copy_from_slice(&seal.to_le_bytes());
    save
}
