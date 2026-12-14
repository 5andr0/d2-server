//! MonStats.bin and MonStats2.bin fields used by the monster AI.
//!
//! Each MonStats record occupies 0x1A8 bytes. Its MonStatsEx field selects the MonStats2 row.

use std::io;

use super::ai::MonStatsAi;
pub(crate) use crate::preset_resources::monstats::merc_type;
use crate::preset_resources::table_records;

pub(crate) const MONSTATS_MEMBER: &str = r"data\global\excel\monstats.bin";
pub(crate) const MONSTATS2_MEMBER: &str = r"data\global\excel\monstats2.bin";
const MONSTATS_STRIDE: usize = 0x1A8;
const MONSTATS2_STRIDE: usize = 0x134;
const MONSTATS2_MDT: usize = 0xF0;

fn i16_at(row: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([row[at], row[at + 1]])
}

fn levels(row: &[u8]) -> [i16; 3] {
    std::array::from_fn(|i| i16_at(row, 0xAA + 2 * i))
}

/// Item prices use the source class even when it has no AI record.
pub(crate) fn class_levels(monstats: &[u8]) -> io::Result<Vec<[i16; 3]>> {
    let (_, rows) = table_records(monstats, "monstats.bin", MONSTATS_STRIDE)?;
    Ok(rows.chunks_exact(MONSTATS_STRIDE).map(levels).collect())
}

/// One class's AI inputs, indexed by MonStats class id.
pub(crate) struct MonStatsTable {
    rows: Vec<Option<MonStatsAi>>,
}

impl MonStatsTable {
    pub(crate) fn parse(monstats: &[u8], monstats2: &[u8]) -> io::Result<Self> {
        let (_, stats) = table_records(monstats, "monstats.bin", MONSTATS_STRIDE)?;
        let (_, stats2) = table_records(monstats2, "monstats2.bin", MONSTATS2_STRIDE)?;
        let stats2: Vec<&[u8]> = stats2.chunks_exact(MONSTATS2_STRIDE).collect();
        let rows = stats
            .chunks_exact(MONSTATS_STRIDE)
            .map(|row| {
                // Skip AI for classes without a MonStats2 row.
                let ex = usize::try_from(i16_at(row, 0x18)).ok()?;
                let row2 = stats2.get(ex)?;
                let mut aip = [[0i16; 3]; 8];
                for (k, by_difficulty) in aip.iter_mut().enumerate() {
                    for (d, value) in by_difficulty.iter_mut().enumerate() {
                        *value = i16_at(row, 0x56 + 6 * k + 2 * d);
                    }
                }
                Some(MonStatsAi {
                    ai: i16_at(row, 0x1E),
                    flags: [row[0x0C], row[0x0D], row[0x0E], row[0x0F]],
                    aidist: [row[0x52], row[0x53], row[0x54]],
                    aip,
                    mdt: [row2[MONSTATS2_MDT], row2[MONSTATS2_MDT + 1]],
                    melee_rng: row2[0x0E],
                    flags2: u32::from_le_bytes([row2[4], row2[5], row2[6], row2[7]]),
                    base_id: i16_at(row, 0x02),
                    next_in_class: i16_at(row, 0x04),
                    minion: std::array::from_fn(|i| i16_at(row, 0x26 + 2 * i)),
                    velocity: i16_at(row, 0x32),
                    run: i16_at(row, 0x34),
                    missiles: std::array::from_fn(|i| i16_at(row, 0x3A + 2 * i)),
                    align: row[0x4C],
                    threat: row[0x4E],
                    aidel: [row[0x4F], row[0x50], row[0x51]],
                    level: levels(row),
                    skills: std::array::from_fn(|i| i16_at(row, 0x170 + 2 * i)),
                    sk_mode: std::array::from_fn(|i| row[0x180 + i]),
                    sk_seq: std::array::from_fn(|i| i16_at(row, 0x188 + 2 * i)),
                    sk_lvl: std::array::from_fn(|i| row[0x198 + i]),
                })
            })
            .collect();
        Ok(Self { rows })
    }

    pub(crate) fn ai(&self, class_id: i32) -> Option<&MonStatsAi> {
        self.rows.get(usize::try_from(class_id).ok()?)?.as_ref()
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }
}
