//! Monster equipment selection shared by room population and live summons.

use std::{collections::BTreeMap, io, sync::Arc};

use super::{DataSource, compiled_rows, read_table};
use crate::seed::Seed;

pub const BLANK: u32 = 0x2020_2020;
const EQUIP: &str = r"data\global\excel\monequip.bin";
const BASES: [&str; 3] = [
    r"data\global\excel\weapons.bin",
    r"data\global\excel\armor.bin",
    r"data\global\excel\misc.bin",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub loc: u8,
    pub code: u32,
    pub item_level: i32,
    pub quality: i32,
}

/// A stock on-init class has one equipment row. Even a failed item lookup
/// advances the slot roll, but only a creatable item gets seeds and a GUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReservedItem {
    pub request: Request,
    pub guid: u32,
    pub init_seed: u32,
    pub mod_seed: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitEquipment {
    pub draws: usize,
    pub item: Option<ReservedItem>,
}

#[derive(Clone, Debug)]
pub struct Row {
    monster: i16,
    level: i16,
    on_init: bool,
    slots: Vec<Request>,
}

impl Row {
    /// Skip only the leading rows above the threshold. On-init is a gate on
    /// the first row for the class, before the level check.
    pub fn eligible(rows: &[Self], level: i32, on_init: bool) -> &[Self] {
        if on_init && !rows.first().is_some_and(|r| r.on_init) {
            return &[];
        }
        &rows[rows.iter().take_while(|r| i32::from(r.level) > level).count()..]
    }

    pub fn select(&self, seed: &mut Seed, item_level: i32) -> Option<Request> {
        if self.slots.is_empty() {
            return None;
        }
        let index = seed.draw_below(self.slots.len() as i32) as usize;
        Some(Request { item_level, ..self.slots[index] })
    }
}

pub struct MonEquip {
    rows: BTreeMap<i32, Arc<[Row]>>,
    pub codes: Vec<u32>,
    versions: Vec<u16>,
    shield_codes: Vec<u32>,
}

impl MonEquip {
    pub fn read(archives: &mut DataSource) -> io::Result<Self> {
        let mut codes = Vec::new();
        let mut versions = Vec::new();
        let mut shield_codes = Vec::new();
        for member in BASES {
            let bytes = read_table(archives, member)?;
            for base in compiled_rows::<0x1a8>(&bytes.bytes, member)? {
                let code = u32::from_le_bytes(base[0x80..0x84].try_into().unwrap());
                // Monster shields require the primary Shield type, without type equivalences.
                if i16::from_le_bytes([base[0x11e], base[0x11f]]) == 2 {
                    shield_codes.push(code);
                }
                codes.push(code);
                versions.push(u16::from_le_bytes([base[0xf6], base[0xf7]]));
            }
        }
        let bytes = read_table(archives, EQUIP)?;
        let entries: Vec<_> = compiled_rows::<0x1c>(&bytes.bytes, EQUIP)?.iter().map(|r| {
            let mut slots = Vec::new();
            for k in 0..3 {
                let loc = r[0x14 + k];
                let code = u32::from_le_bytes(r[8 + 4 * k..12 + 4 * k].try_into().unwrap());
                if !(1..=10).contains(&loc) || (code != BLANK && !codes.contains(&code)) {
                    break;
                }
                let quality = i32::from(r[0x17 + k]);
                let quality = if quality < 8 { quality } else { 0 };
                slots.push(Request { loc, code, item_level: 0, quality });
            }
            Row {
                monster: i16::from_le_bytes([r[0], r[1]]),
                level: i16::from_le_bytes([r[2], r[3]]),
                on_init: r[4] != 0,
                slots,
            }
        }).collect();
        // The class links to its first contiguous run of rows.
        let mut rows = BTreeMap::new();
        for group in entries.chunk_by(|a, b| a.monster == b.monster) {
            rows.entry(i32::from(group[0].monster)).or_insert_with(|| Arc::from(group));
        }
        Ok(Self { rows, codes, versions, shield_codes })
    }

    pub fn is_shield_component(&self, code: u32) -> bool {
        code != 0 && code != u32::from_le_bytes(*b"tch ") && self.shield_codes.contains(&code)
    }

    pub fn for_class(&self, class: i32) -> Option<Arc<[Row]>> {
        self.rows.get(&class).cloned()
    }

    pub fn creatable(&self, code: u32, expansion: bool) -> bool {
        code != BLANK && self.codes.iter().position(|&c| c == code).is_some_and(|i| expansion || self.versions[i] < 100)
    }
}
