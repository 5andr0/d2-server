//! NPC tables and rules for store inventory, repairs, gambling and hiring.

pub(crate) mod packets;
pub(crate) mod price;
pub(crate) mod rolls;
pub(crate) mod store;
#[cfg(test)]
mod tests;

use std::io;

use crate::data_source::{DataSource, strings::StringIds};
use crate::item::tables::{ItemTables, i32_at, u16_at};

/// Initial NPC records by monster class, store availability and act.
pub(crate) const INIT_TABLE: [(i32, bool, u8); 43] = [
    (0x94, true, 0),
    (0x92, false, 0),
    (0x9a, true, 0),
    (0x96, false, 0),
    (0x93, true, 0),
    (0x9b, false, 0),
    (0x10a, false, 0),
    (0xaf, false, 1),
    (0xb0, false, 1),
    (0xb1, true, 1),
    (0xb2, true, 1),
    (0xca, true, 1),
    (0xc8, false, 1),
    (0xd2, false, 1),
    (0xc9, false, 1),
    (0xc6, false, 1),
    (0xc7, true, 1),
    (0x179, false, 1),
    (0x17a, false, 1),
    (0x109, false, 0),
    (0xf4, false, 1),
    (0xf5, false, 2),
    (0xfb, false, 2),
    (0xfc, true, 2),
    (0xfd, true, 2),
    (0xfe, true, 2),
    (0xff, true, 2),
    (0x108, false, 2),
    (0xf6, false, 3),
    (0x196, false, 3),
    (0x16f, false, 3),
    (0x198, false, 3),
    (0x101, true, 3),
    (0x195, true, 3),
    (0x129, false, 2),
    (0x14b, false, 1),
    (0x201, true, 4),
    (0x200, true, 4),
    (0x1ff, true, 4),
    (0x202, true, 4),
    (0x203, false, 4),
    (0x209, false, 4),
    (0x208, false, 4),
];

/// Store settings for a trading NPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Store {
    /// Vendor column in Items.txt.
    pub(crate) vendor: usize,
    /// `unk04` / `unk05`.
    pub(crate) repair: bool,
    /// Whether this vendor offers gambling.
    pub(crate) gamble: bool,
}

/// The store table: class, vendor column, repair, gamble.
const STORES: [(i32, usize, bool, bool); 17] = [
    (0x101, 0xc, true, false),
    (0xfe, 7, false, true),
    (0x9a, 2, true, false),
    (0xb2, 3, true, false),
    (0xfc, 10, true, false),
    (0xfd, 6, true, false),
    (0x94, 0, false, false),
    (0xb1, 5, false, false),
    (0xca, 4, false, false),
    (0xff, 8, false, false),
    (0x93, 1, true, true),
    (0xc7, 9, false, true),
    (0x195, 0xd, true, true),
    (0x1ff, 0xf, true, false),
    (0x202, 0xf, false, true),
    (0x200, 0x10, true, true),
    (0x201, 0xe, false, false),
];

/// Look up a store only for classes configured to have one.
pub(crate) fn store_of(class: i32) -> Option<Store> {
    let (_, has_store, _) = INIT_TABLE.iter().find(|row| row.0 == class)?;
    if !has_store {
        return None;
    }
    STORES.iter().find(|row| row.0 == class).map(|&(_, vendor, repair, gamble)| Store { vendor, repair, gamble })
}

/// The init row's act of a class.
pub(crate) fn act_of(class: i32) -> Option<u8> {
    INIT_TABLE.iter().find(|row| row.0 == class).map(|row| row.2)
}

/// NPC classes offering trade through menu 1.
pub(crate) const TRADE_CLASSES: [i32; 16] = [0x93, 0x94, 0x9a, 0xb1, 0xb2, 0xc7, 0xca, 0xfc, 0xfd, 0xfe, 0xff, 0x101, 0x195, 0x1ff, 0x200, 0x201];
/// NPC classes offering gambling through menu 2.
pub(crate) const GAMBLE_CLASSES: [i32; 6] = [0x93, 0xc7, 0xfe, 0x195, 0x200, 0x202];
/// NPCs offering hirelings.
pub(crate) const HIRE_CLASSES: [i32; 4] = [0x96, 0xc6, 0x203, 0xfc];
/// Classes that bypass normal trade handling.
pub(crate) const NO_TRADE_REFRESH: [i32; 3] = [0x96, 0x203, 0xc6];
/// NPCs offering repairs.
pub(crate) const REPAIR_CLASSES: [i32; 5] = [0x101, 0x9a, 0xb2, 0x1ff, 0xfd];
/// NPCs offering hireling resurrection.
pub(crate) const RESURRECT_CLASSES: [i32; 5] = [0x96, 0xc6, 0xfc, 0x16f, 0x203];
/// Deckard Cain variants offering identification in Acts I through V.
pub(crate) const CAIN_CLASSES: [i32; 5] = [0xf4, 0xf5, 0xf6, 0x109, 0x208];

const HIRELING_MEMBER: &str = r"data\global\excel\hireling.bin";
const NPC_MEMBER: &str = r"data\global\excel\npc.bin";
const GAMBLE_MEMBER: &str = r"data\global\excel\gamble.bin";
const DIFFICULTYLEVELS_MEMBER: &str = r"data\global\excel\difficultylevels.bin";
const CHARSTATS_MEMBER: &str = r"data\global\excel\charstats.bin";
const CHARSTATS_STRIDE: usize = 0xC4;
const NPC_STRIDE: usize = 0x4C;
const GAMBLE_STRIDE: usize = 0xC;
const DIFFICULTYLEVELS_STRIDE: usize = 0x58;
const HIRELING_STRIDE: usize = 0x118;
const SKILLS_COSTMULT: usize = 0x234;
const SKILLS_COSTADD: usize = 0x238;
const SKILLS_REQLEVEL: usize = 0x174;
const BOOKS_COSTPERCHARGE: usize = 0x14;
/// Item vendor columns by vendor index.
const VENDOR_MIN: usize = 0x146;
const VENDOR_MAX: usize = 0x157;
const VENDOR_MAGIC_MIN: usize = 0x168;
const VENDOR_MAGIC_MAX: usize = 0x179;
const VENDOR_MAGIC_LVL: usize = 0x18A;
const PERM_STORE_ITEM: usize = 0x1A4;
pub(crate) const VENDORS: usize = 17;

/// One rolled stock entry (12 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TradeEntry {
    pub(crate) class: i32,
    pub(crate) min: i32,
    pub(crate) max: i32,
    pub(crate) magic_min: i32,
    pub(crate) magic_max: i32,
    pub(crate) magic_lvl: i32,
}

/// Vendor stock divided into rolled entries and permanent codes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Vendor {
    pub(crate) trade: Vec<TradeEntry>,
    pub(crate) permanent: Vec<u32>,
}

/// NPC pricing row.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NpcRow {
    pub(crate) npc: i32,
    pub(crate) sell_mult: i32,
    pub(crate) buy_mult: i32,
    pub(crate) rep_mult: i32,
    pub(crate) quest_flag: [i32; 3],
    pub(crate) quest_sell: [i32; 3],
    pub(crate) quest_buy: [i32; 3],
    pub(crate) quest_rep: [i32; 3],
    pub(crate) max_buy: [i32; 3],
}

/// ItemStatCost fields used to price items.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StatCostRow {
    pub(crate) multiply: i32,
    pub(crate) add: i32,
    pub(crate) valshift: u8,
    pub(crate) encode: u8,
}

/// Skills.txt `costmult`, `costadd` and `reqlevel`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SkillCost {
    pub(crate) mult: i32,
    pub(crate) add: i32,
    pub(crate) req_level: i32,
}

/// Hireling fields used to generate offers and roll stats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HireRow {
    pub(crate) version: u16,
    pub(crate) id: i32,
    pub(crate) class: i32,
    pub(crate) act: i32,
    pub(crate) difficulty: i32,
    pub(crate) seller: i32,
    pub(crate) gold: i32,
    pub(crate) level: i32,
    pub(crate) exp_per_lvl: i32,
    pub(crate) name_first: u16,
    pub(crate) name_last: u16,
}

/// Base class attributes and per-point vital gains for stat allocation and resets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CharStatsRow {
    pub(crate) str_base: u8,
    pub(crate) dex_base: u8,
    pub(crate) int_base: u8,
    pub(crate) vit_base: u8,
    pub(crate) life_per_vitality: u8,
    pub(crate) stamina_per_vitality: u8,
    pub(crate) mana_per_magic: u8,
    /// Mana regeneration at offset 0x3A.
    pub(crate) mana_regen: u8,
}

/// Skill fields used for allocation (0x3B) and resets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkillAllocRow {
    /// `charclass` (0x0C).
    pub(crate) charclass: i8,
    /// Skill availability at byte 0x05, mask 0x04.
    pub(crate) in_game: bool,
    /// `passivestate` (0x94).
    pub(crate) passivestate: i16,
    /// Maximum level at 0x12C. Nonpositive values default to 20.
    pub(crate) maxlvl: i16,
    /// `skpoints` (0x170; `-1` means cost 1).
    pub(crate) skpoints: i32,
    /// `reqlevel` (0x174).
    pub(crate) reqlevel: i16,
    /// `reqstr` (0x176), `reqdex` (0x178), `reqint` (0x17A), `reqvit` (0x17C).
    pub(crate) reqstr: i16,
    pub(crate) reqdex: i16,
    pub(crate) reqint: i16,
    pub(crate) reqvit: i16,
    /// `reqskill[3]` (0x17E, 0x180, 0x182).
    pub(crate) reqskill: [i16; 3],
}

/// The NPC tables beside [`ItemTables`].
#[derive(Clone, Debug, Default)]
pub(crate) struct NpcTables {
    pub(crate) vendors: Vec<Vendor>,
    pub(crate) npc_rows: Vec<NpcRow>,
    /// Gamble classes sorted by item level.
    pub(crate) gamble: Vec<i32>,
    /// Upper index bound for each gambling level.
    pub(crate) gamble_limits: Vec<i32>,
    /// Difficulty-specific gamble quality and upgrade chances.
    pub(crate) gamble_weights: Vec<[i32; 5]>,
    pub(crate) stat_costs: Vec<StatCostRow>,
    pub(crate) skills: Vec<SkillCost>,
    pub(crate) book_costs: Vec<i32>,
    /// Source monster levels by class and difficulty for body-part pricing.
    pub(crate) monster_levels: Vec<[i16; 3]>,
    /// LowQualityItems `Name` (`"Cracked"` is not resold or stocked).
    pub(crate) low_quality: Vec<Vec<u8>>,
    pub(crate) hirelings: Vec<HireRow>,
    /// `CharStats.txt` per-class base stats and per-point vital gains.
    pub(crate) char_stats: Vec<CharStatsRow>,
    /// Skill allocation and reset rules from `Skills.txt`.
    pub(crate) skill_alloc: Vec<SkillAllocRow>,
    /// Single-carry flag in a unique item row at byte 0x2C, mask 0x04.
    pub(crate) unique_carry1: Vec<bool>,
}

impl NpcTables {
    pub(crate) fn load(archives: &mut DataSource, items: &ItemTables, strings: &StringIds) -> io::Result<Self> {
        let mut read = |name: &str| crate::preset_resources::read_table(archives, name).map(|member| member.bytes);
        use crate::item::tables::{BOOKS_MEMBER, BOOKS_STRIDE, ITEMSTATCOST_MEMBER, ITEMSTATCOST_STRIDE, LOWQUALITYITEMS_MEMBER, LOWQUALITYITEMS_STRIDE, SKILLS_MEMBER, SKILLS_STRIDE, UNIQUEITEMS_MEMBER, UNIQUEITEMS_STRIDE};
        let rows = |bytes: &[u8], name: &str, stride: usize| -> io::Result<Vec<Vec<u8>>> {
            let (_, records) = crate::preset_resources::table_records(bytes, name, stride)?;
            Ok(records.chunks_exact(stride).map(<[u8]>::to_vec).collect())
        };
        let npc_rows = rows(&read(NPC_MEMBER)?, "npc.bin", NPC_STRIDE)?.iter().map(|r| npc_row(r)).collect();
        let gamble_codes: Vec<u32> = rows(&read(GAMBLE_MEMBER)?, "gamble.bin", GAMBLE_STRIDE)?.iter().map(|r| u32::from_le_bytes([r[0], r[1], r[2], r[3]])).collect();
        let (gamble, gamble_limits) = gamble_table(items, &gamble_codes)?;
        let gamble_weights = rows(&read(DIFFICULTYLEVELS_MEMBER)?, "difficultylevels.bin", DIFFICULTYLEVELS_STRIDE)?
            .iter()
            .map(|r| std::array::from_fn(|k| i32_at(r, 0x44 + 4 * k)))
            .collect();
        let stat_costs = rows(&read(ITEMSTATCOST_MEMBER)?, "itemstatcost.bin", ITEMSTATCOST_STRIDE)?
            .iter()
            .map(|r| StatCostRow { multiply: i32_at(r, 0x10), add: i32_at(r, 0x14), valshift: r[0x18], encode: r[0x30] })
            .collect();
        let raw_skills = rows(&read(SKILLS_MEMBER)?, "skills.bin", SKILLS_STRIDE)?;
        let skills = raw_skills
            .iter()
            .map(|r| SkillCost { mult: i32_at(r, SKILLS_COSTMULT), add: i32_at(r, SKILLS_COSTADD), req_level: i32::from(u16_at(r, SKILLS_REQLEVEL) as i16) })
            .collect();
        let skill_alloc = raw_skills
            .iter()
            .map(|r| SkillAllocRow {
                charclass: r[0x0C] as i8,
                in_game: r[0x05] & 0x04 != 0,
                passivestate: u16_at(r, 0x94) as i16,
                maxlvl: u16_at(r, 0x12C) as i16,
                skpoints: i32_at(r, 0x170),
                reqlevel: u16_at(r, 0x174) as i16,
                reqstr: u16_at(r, 0x176) as i16,
                reqdex: u16_at(r, 0x178) as i16,
                reqint: u16_at(r, 0x17A) as i16,
                reqvit: u16_at(r, 0x17C) as i16,
                reqskill: [u16_at(r, 0x17E) as i16, u16_at(r, 0x180) as i16, u16_at(r, 0x182) as i16],
            })
            .collect();
        let char_stats = rows(&read(CHARSTATS_MEMBER)?, "charstats.bin", CHARSTATS_STRIDE)?
            .iter()
            .map(|r| CharStatsRow {
                str_base: r[0x30],
                dex_base: r[0x31],
                int_base: r[0x32],
                vit_base: r[0x33],
                life_per_vitality: r[0x46],
                stamina_per_vitality: r[0x47],
                mana_per_magic: r[0x48],
                mana_regen: r[0x3A],
            })
            .collect();
        let unique_carry1 = rows(&read(UNIQUEITEMS_MEMBER)?, "uniqueitems.bin", UNIQUEITEMS_STRIDE)?
            .iter()
            .map(|r| r[0x2C] & 0x04 != 0)
            .collect();
        let book_costs = rows(&read(BOOKS_MEMBER)?, "books.bin", BOOKS_STRIDE)?.iter().map(|r| i32_at(r, BOOKS_COSTPERCHARGE)).collect();
        let low_quality = rows(&read(LOWQUALITYITEMS_MEMBER)?, "lowqualityitems.bin", LOWQUALITYITEMS_STRIDE)?
            .iter()
            .map(|r| crate::item::tables::c_str(r, 0, 0x20).to_vec())
            .collect();
        let hirelings = rows(&read(HIRELING_MEMBER)?, "hireling.bin", HIRELING_STRIDE)?
            .iter()
            .map(|r| hire_row(r, strings))
            .collect::<io::Result<Vec<_>>>()?;
        let monster_levels = crate::monster::monstats::class_levels(&read(crate::monster::monstats::MONSTATS_MEMBER)?)?;
        Ok(Self { vendors: vendors(items), npc_rows, gamble, gamble_limits, gamble_weights, stat_costs, skills, book_costs, monster_levels, low_quality, hirelings, char_stats, skill_alloc, unique_carry1 })
    }

    /// Find the first NPC row for this class.
    pub(crate) fn npc_row(&self, class: i32) -> Option<&NpcRow> {
        self.npc_rows.iter().find(|row| row.npc == class)
    }
}

fn npc_row(r: &[u8]) -> NpcRow {
    let three = |at: usize| std::array::from_fn(|k| i32_at(r, at + 4 * k));
    NpcRow {
        npc: i32_at(r, 0),
        sell_mult: i32_at(r, 4),
        buy_mult: i32_at(r, 8),
        rep_mult: i32_at(r, 0xC),
        quest_flag: three(0x10),
        quest_sell: three(0x1C),
        quest_buy: three(0x28),
        quest_rep: three(0x34),
        max_buy: three(0x40),
    }
}

fn hire_row(r: &[u8], strings: &StringIds) -> io::Result<HireRow> {
    let (name_first, name_last) = crate::monster::live::combat::merc_load::hireling_names(r, strings)?;
    Ok(HireRow {
        version: u16_at(r, 0),
        id: i32_at(r, 4),
        class: i32_at(r, 8),
        act: i32_at(r, 0xC),
        difficulty: i32_at(r, 0x10),
        seller: i32_at(r, 0x14),
        gold: i32_at(r, 0x18),
        level: i32_at(r, 0x1C),
        exp_per_lvl: i32_at(r, 0x20),
        name_first,
        name_last,
    })
}

/// Split spawnable vendor rows with a regular or magic maximum into rolled stock and permanent
/// codes.
pub(crate) fn vendors(items: &ItemTables) -> Vec<Vendor> {
    (0..VENDORS)
        .map(|v| {
            let mut vendor = Vendor::default();
            for (class, row) in items.items.iter().enumerate() {
                let raw = &row.0;
                if !row.spawnable() || (raw[VENDOR_MAX + v] == 0 && raw[VENDOR_MAGIC_MAX + v] == 0) {
                    continue;
                }
                if raw[PERM_STORE_ITEM] == 0 {
                    vendor.trade.push(TradeEntry {
                        class: class as i32,
                        min: i32::from(raw[VENDOR_MIN + v]),
                        max: i32::from(raw[VENDOR_MAX + v]),
                        magic_min: i32::from(raw[VENDOR_MAGIC_MIN + v]),
                        magic_max: i32::from(raw[VENDOR_MAGIC_MAX + v]),
                        magic_lvl: i32::from(raw[VENDOR_MAGIC_LVL + v]),
                    });
                } else {
                    vendor.permanent.push(row.code());
                }
            }
            vendor
        })
        .collect()
}

/// Sort gamble codes by base item level. Level zero starts at index 2. Other levels stop at the
/// first higher entry or the end of the table.
pub(crate) fn gamble_table(items: &ItemTables, codes: &[u32]) -> io::Result<(Vec<i32>, Vec<i32>)> {
    let mut entries = Vec::with_capacity(codes.len());
    for &code in codes {
        let class = items.class_from_code(code).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("gamble.bin code {code:#x}")))?;
        let level = items.item(class).map_or(0, |row| row.level());
        entries.push((level, class));
    }
    rolls::crt_qsort(&mut entries, |a, b| a.0.cmp(&b.0));
    let mut limits = vec![0i32; 100];
    limits[0] = 2;
    for (level, limit) in limits.iter_mut().enumerate().skip(1) {
        *limit = entries.iter().position(|e| (level as u8) < e.0).unwrap_or(entries.len()) as i32;
    }
    Ok((entries.iter().map(|e| e.1).collect(), limits))
}
