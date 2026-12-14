//! Synthetic expansion characters shared by the gateway and TCP/IP hosts.

use d2_save::{
    save_header::{MAGIC, VERSION, checksum},
    save_sections::{CharStat, SKILL_COUNT, STATS_OFFSET, encode_stats},
};

pub(crate) const SAVED_SKILL_COUNT_OFFSET: usize = 0x2a;
pub(crate) const SAVED_LEVEL_OFFSET: usize = 0x2b;
pub(crate) const SAVED_DIFFICULTY_OFFSET: usize = 0xa8;
pub(crate) const SAVED_STATUS_OFFSET: usize = 36;
pub(crate) const SAVED_CLASS_OFFSET: usize = 40;
pub(crate) const SAVED_NAME_OFFSET: usize = 20;
pub(crate) const SAVED_TIMESTAMP_OFFSET: usize = 0x30;
pub(crate) const STAT_LIFE: u32 = 6;
pub(crate) const STAT_MAX_LIFE: u32 = 7;
pub(crate) const STAT_STAMINA: u32 = 10;
pub(crate) const STAT_MAX_STAMINA: u32 = 11;
pub(crate) const STAT_LEVEL: u32 = 12;
pub(crate) const STAT_GOLD: u32 = 14;

/// Life `life` of 50, stamina 80 of 80, level 1 and `gold` in the inventory.
pub(crate) fn vitals(life: u32, gold: u32) -> Vec<CharStat> {
    let stat = |id, value| CharStat { id, param: 0, value };
    vec![
        stat(STAT_LIFE, life << 8),
        stat(STAT_MAX_LIFE, 50 << 8),
        stat(STAT_STAMINA, 80 << 8),
        stat(STAT_MAX_STAMINA, 80 << 8),
        stat(STAT_LEVEL, 1),
        stat(STAT_GOLD, gold),
    ]
}

pub(crate) fn character_prefix(name: &str, class_id: u8) -> Vec<u8> {
    let mut bytes = vec![0; STATS_OFFSET];
    bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
    }
    bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    bytes[SAVED_NAME_OFFSET..SAVED_NAME_OFFSET + name.len()].copy_from_slice(name.as_bytes());
    bytes[SAVED_STATUS_OFFSET] = 0x20;
    bytes[SAVED_CLASS_OFFSET] = class_id;
    bytes[SAVED_SKILL_COUNT_OFFSET] = SKILL_COUNT as u8;
    bytes[SAVED_LEVEL_OFFSET] = 1;
    bytes[SAVED_TIMESTAMP_OFFSET..SAVED_TIMESTAMP_OFFSET + 4]
        .copy_from_slice(&946_684_800_u32.to_le_bytes());
    bytes[SAVED_DIFFICULTY_OFFSET] = 0x80;
    bytes
}

pub(crate) fn seal(save: &mut [u8]) {
    let size = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
}

pub(crate) fn old_save(
    name: &str,
    class_id: u8,
    version: u32,
    gold: u32,
    items: &[u8],
    width: impl Fn(u32) -> Option<(u32, u32)>,
) -> Vec<u8> {
    let mut save = character_prefix(name, class_id);
    save[4..8].copy_from_slice(&version.to_le_bytes());
    save[0x29] = 16;
    let stats = vitals(50, gold);
    if version < 0x5f {
        let mask = stats.iter().fold(0u16, |mask, stat| mask | (1 << stat.id));
        save.extend_from_slice(b"gf");
        save.extend_from_slice(&mask.to_le_bytes());
        for stat in stats {
            save.extend_from_slice(&stat.value.to_le_bytes());
        }
    } else {
        save.extend_from_slice(&encode_stats(&stats, width).unwrap());
    }
    // A short rank list puts the inventory immediately after the first skill.
    save[SAVED_SKILL_COUNT_OFFSET] = 1;
    save.extend_from_slice(b"if\x01");
    save.extend_from_slice(items);
    save.extend_from_slice(b"JM\0\0jfkf\0");
    seal(&mut save);
    save
}
