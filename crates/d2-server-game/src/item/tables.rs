//! Decode compiled item tables for drop rolls and item generation. Merge weapons, armor and
//! miscellaneous rows in class order and precompute item type ancestry for membership checks.

use std::io;

use crate::player_classes::PlayerClasses;
use crate::preset_resources::table_records;
use super::inventory_grid::{InventoryGrids, Layout};
pub(crate) use crate::properties::{PROPERTIES_MEMBER, PROPERTIES_STRIDE, Property, PropertyRow};

mod native;
#[cfg(test)]
mod native_tests;
pub(super) use native::Choice;

pub(crate) const WEAPONS_MEMBER: &str = r"data\global\excel\weapons.bin";
pub(crate) const ARMOR_MEMBER: &str = r"data\global\excel\armor.bin";
pub(crate) const MISC_MEMBER: &str = r"data\global\excel\misc.bin";
/// Compiled item formulas.
pub(crate) const ITEMSCODE_MEMBER: &str = r"data\global\excel\itemscode.bin";
pub(crate) const STATES_MEMBER: &str = r"data\global\excel\states.bin";
pub(crate) const CHARSTATS_MEMBER: &str = r"data\global\excel\charstats.bin";
pub(crate) const ITEMTYPES_MEMBER: &str = r"data\global\excel\itemtypes.bin";
pub(crate) const ITEMRATIO_MEMBER: &str = r"data\global\excel\itemratio.bin";
pub(crate) const UNIQUEITEMS_MEMBER: &str = r"data\global\excel\uniqueitems.bin";
pub(crate) const SETITEMS_MEMBER: &str = r"data\global\excel\setitems.bin";
pub(crate) const SETS_MEMBER: &str = r"data\global\excel\sets.bin";
pub(crate) const GEMS_MEMBER: &str = r"data\global\excel\gems.bin";
/// Set row size (0x128).
pub(crate) const SETS_STRIDE: usize = 0x128;
/// Gem row size (0xC0).
pub(crate) const GEMS_STRIDE: usize = 0xC0;
pub(crate) const TREASURECLASSEX_MEMBER: &str = r"data\global\excel\treasureclassex.bin";

pub(crate) const ITEMSTATCOST_MEMBER: &str = r"data\global\excel\itemstatcost.bin";
pub(crate) const BELTS_MEMBER: &str = r"data\global\excel\belts.bin";
pub(crate) const INVENTORY_MEMBER: &str = r"data\global\excel\inventory.bin";
/// Belt index, box count at 0x04 and sixteen 16-byte rectangles starting at 0x08.
const BELTS_STRIDE: usize = 0x108;

pub(crate) const ITEMS_STRIDE: usize = 0x1A8;
pub(crate) const ITEMTYPES_STRIDE: usize = 0xE4;
pub(crate) const ITEMRATIO_STRIDE: usize = 0x44;
pub(crate) const UNIQUEITEMS_STRIDE: usize = 0x14C;
pub(crate) const SETITEMS_STRIDE: usize = 0x1B8;
pub(crate) const TREASURECLASSEX_STRIDE: usize = 0x2E0;
/// ItemStatCost row size.
pub(crate) const ITEMSTATCOST_STRIDE: usize = 0x144;

pub(crate) const MAGICSUFFIX_MEMBER: &str = r"data\global\excel\magicsuffix.bin";
pub(crate) const MAGICPREFIX_MEMBER: &str = r"data\global\excel\magicprefix.bin";
pub(crate) const AUTOMAGIC_MEMBER: &str = r"data\global\excel\automagic.bin";
pub(crate) const RARESUFFIX_MEMBER: &str = r"data\global\excel\raresuffix.bin";
pub(crate) const RAREPREFIX_MEMBER: &str = r"data\global\excel\rareprefix.bin";
pub(crate) const QUALITYITEMS_MEMBER: &str = r"data\global\excel\qualityitems.bin";
pub(crate) const LOWQUALITYITEMS_MEMBER: &str = r"data\global\excel\lowqualityitems.bin";
pub(crate) const BOOKS_MEMBER: &str = r"data\global\excel\books.bin";
pub(crate) const SKILLS_MEMBER: &str = r"data\global\excel\skills.bin";
/// Magic affix row size.
pub(crate) const MAGICAFFIX_STRIDE: usize = 0x90;
/// Rare affix row size.
pub(crate) const RAREAFFIX_STRIDE: usize = 0x48;
/// Superior quality row size.
pub(crate) const QUALITYITEMS_STRIDE: usize = 0x70;
/// Low quality row size.
pub(crate) const LOWQUALITYITEMS_STRIDE: usize = 0x22;
/// Book row size.
pub(crate) const BOOKS_STRIDE: usize = 0x20;
/// Skill row size.
pub(crate) const SKILLS_STRIDE: usize = 0x23C;

/// Item types used in drop and generation rules.
pub(crate) mod item_type {
    pub(crate) const NONE1: i32 = 0;
    pub(crate) const ARMOR: i32 = 3;
    pub(crate) const GOLD: i32 = 4;
    pub(crate) const PLAYER_BODY_PART: i32 = 7;
    pub(crate) const POTION: i32 = 9;
    pub(crate) const ELIXIR: i32 = 11;
    pub(crate) const CHARM: i32 = 13;
    pub(crate) const BOOK: i32 = 18;
    pub(crate) const BELT: i32 = 19;
    pub(crate) const SCROLL: i32 = 22;
    pub(crate) const HELM: i32 = 37;
    pub(crate) const MISSILE_POTION: i32 = 38;
    pub(crate) const BODY_PART: i32 = 40;
    pub(crate) const WEAPON: i32 = 45;
    pub(crate) const ANY_ARMOR: i32 = 50;
    pub(crate) const MISCELLANEOUS: i32 = 52;
    pub(crate) const SOCKET_FILLER: i32 = 53;
    pub(crate) const BOW_QUIVER: i32 = 5;
    pub(crate) const CROSSBOW_QUIVER: i32 = 6;
    pub(crate) const RING: i32 = 10;
    pub(crate) const BOW: i32 = 27;
    pub(crate) const CROSSBOW: i32 = 35;
    pub(crate) const KEY: i32 = 41;
    pub(crate) const ANY_SHIELD: i32 = 51;
    pub(crate) const GEM: i32 = 20;
}

pub(crate) fn i16_at(row: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([row[at], row[at + 1]])
}

pub(crate) fn u16_at(row: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([row[at], row[at + 1]])
}

pub(crate) fn i32_at(row: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(row[at..at + 4].try_into().expect("four bytes"))
}

pub(crate) fn u32_at(row: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(row[at..at + 4].try_into().expect("four bytes"))
}

/// A NUL-terminated field of `size` bytes.
pub(crate) fn c_str(row: &[u8], at: usize, size: usize) -> &[u8] {
    let field = &row[at..at + size];
    &field[..field.iter().position(|&b| b == 0).unwrap_or(size)]
}

/// Raw base item row with accessors for the fields used by the server.
#[derive(Clone, Debug)]
pub(crate) struct ItemRow(pub(crate) Vec<u8>);

impl ItemRow {
    pub(crate) fn code(&self) -> u32 {
        u32_at(&self.0, 0x80)
    }
    pub(crate) fn code_bytes(&self) -> [u8; 4] {
        self.code().to_le_bytes()
    }
    /// Use the item's own code if its normal code is empty, as for rings and amulets.
    pub(crate) fn norm_code(&self) -> u32 {
        match u32_at(&self.0, 0x84) {
            0 => self.code(),
            norm => norm,
        }
    }
    pub(crate) fn uber_code(&self) -> u32 {
        u32_at(&self.0, 0x88)
    }
    pub(crate) fn ultra_code(&self) -> u32 {
        u32_at(&self.0, 0x8C)
    }
    pub(crate) fn min_ac(&self) -> i32 {
        i32_at(&self.0, 0xCC)
    }
    pub(crate) fn max_ac(&self) -> i32 {
        i32_at(&self.0, 0xD0)
    }
    pub(crate) fn speed(&self) -> i32 {
        i32_at(&self.0, 0xD8)
    }
    pub(crate) fn bitfield1(&self) -> i32 {
        i32_at(&self.0, 0xDC)
    }
    pub(crate) fn min_stack(&self) -> i32 {
        i32_at(&self.0, 0xE4)
    }
    pub(crate) fn max_stack(&self) -> i32 {
        i32_at(&self.0, 0xE8)
    }
    pub(crate) fn spawn_stack(&self) -> i32 {
        i32_at(&self.0, 0xEC)
    }
    pub(crate) fn version(&self) -> u16 {
        u16_at(&self.0, 0xF6)
    }
    pub(crate) fn auto_prefix(&self) -> i16 {
        i16_at(&self.0, 0xF8)
    }
    pub(crate) fn native_rarity(&self) -> u16 {
        u16_at(&self.0, 0x1A6)
    }
    pub(crate) fn level(&self) -> u8 {
        self.0[0xFD]
    }
    pub(crate) fn min_dam(&self) -> u8 {
        self.0[0xFE]
    }
    pub(crate) fn max_dam(&self) -> u8 {
        self.0[0xFF]
    }
    pub(crate) fn min_mis_dam(&self) -> u8 {
        self.0[0x100]
    }
    pub(crate) fn max_mis_dam(&self) -> u8 {
        self.0[0x101]
    }
    pub(crate) fn min_dam2(&self) -> u8 {
        self.0[0x102]
    }
    pub(crate) fn max_dam2(&self) -> u8 {
        self.0[0x103]
    }
    pub(crate) fn inv_width(&self) -> u8 {
        self.0[0x10F]
    }
    pub(crate) fn inv_height(&self) -> u8 {
        self.0[0x110]
    }
    pub(crate) fn block(&self) -> u8 {
        self.0[0x111]
    }
    /// Gem or rune modifier block for this container (0x13E).
    pub(crate) fn gem_apply_type(&self) -> u8 {
        self.0[0x13E]
    }
    /// Unequipped item category for 0x9C (0x115).
    pub(crate) fn component(&self) -> u8 {
        self.0[0x115]
    }
    /// Item spell dispatch index (0x94).
    pub(crate) fn p_spell(&self) -> i32 {
        i32_at(&self.0, 0x94)
    }
    /// Applied state (0x98).
    pub(crate) fn state(&self) -> i16 {
        i16_at(&self.0, 0x98)
    }
    /// States cleared before refreshing a buff (0x9A and 0x9C).
    pub(crate) fn cstate(&self, i: usize) -> i16 {
        i16_at(&self.0, 0x9A + 2 * i)
    }
    /// Three affected stats at 0x9E, 0xA0 and 0xA2.
    pub(crate) fn spell_stat(&self, i: usize) -> i16 {
        i16_at(&self.0, 0x9E + 2 * i)
    }
    /// Formula offsets into `itemscode.bin` at 0xA4, 0xA8 and 0xAC.
    pub(crate) fn spell_calc(&self, i: usize) -> u32 {
        u32_at(&self.0, 0xA4 + 4 * i)
    }
    /// Duration formula offset (0xB0).
    pub(crate) fn spell_len(&self) -> u32 {
        u32_at(&self.0, 0xB0)
    }
    /// Upgraded gem code at 0xBC, or `"non "` if absent.
    pub(crate) fn better_gem(&self) -> u32 {
        u32_at(&self.0, 0xBC)
    }
    pub(crate) fn durability(&self) -> u8 {
        self.0[0x112]
    }
    pub(crate) fn no_durability(&self) -> bool {
        self.0[0x113] != 0
    }
    pub(crate) fn two_handed(&self) -> bool {
        self.0[0x11C] != 0
    }
    pub(crate) fn item_type(&self) -> i32 {
        i32::from(i16_at(&self.0, 0x11E))
    }
    pub(crate) fn item_type2(&self) -> i32 {
        i32::from(i16_at(&self.0, 0x120))
    }
    pub(crate) fn obelisk_subtype(&self) -> u8 {
        self.0[0x122]
    }
    /// Drop sound (0x124).
    pub(crate) fn drop_sound(&self) -> u16 {
        u16_at(&self.0, 0x124)
    }
    pub(crate) fn unique(&self) -> bool {
        self.0[0x129] != 0
    }
    pub(crate) fn quest(&self) -> bool {
        self.0[0x12A] != 0
    }
    /// Quest item marker for pickup checks.
    pub(crate) fn quest_id(&self) -> u8 {
        self.0[0x12A]
    }
    /// Required strength.
    pub(crate) fn req_str(&self) -> u16 {
        u16_at(&self.0, 0x10A)
    }
    /// Required dexterity.
    pub(crate) fn req_dex(&self) -> u16 {
        u16_at(&self.0, 0x10C)
    }
    /// `b1or2Handed`.
    pub(crate) fn one_or_two_handed(&self) -> bool {
        self.0[0x13D] != 0
    }
    pub(crate) fn quest_diff_check(&self) -> bool {
        self.0[0x12B] != 0
    }
    pub(crate) fn belt(&self) -> u8 {
        self.0[0x130]
    }
    pub(crate) fn auto_belt(&self) -> bool {
        self.0[0x131] != 0
    }
    pub(crate) fn stackable(&self) -> bool {
        self.0[0x132] != 0
    }
    pub(crate) fn spawnable(&self) -> bool {
        self.0[0x133] != 0
    }
    pub(crate) fn has_inv(&self) -> bool {
        self.0[0x137] != 0
    }
    pub(crate) fn gem_sockets(&self) -> u8 {
        self.0[0x138]
    }
    pub(crate) fn level_req(&self) -> u8 {
        self.0[0x13F]
    }
    pub(crate) fn magic_lvl(&self) -> u8 {
        self.0[0x140]
    }
    pub(crate) fn compact_save(&self) -> bool {
        self.0[0x143] != 0
    }
    /// Personalization eligibility (0x145).
    pub(crate) fn nameable(&self) -> bool {
        self.0[0x145] != 0
    }
    /// Usability and spell icon (0x134).
    pub(crate) fn spell_icon(&self) -> u8 {
        self.0[0x134]
    }
    pub(crate) fn useable(&self) -> bool {
        self.0[0x11D] != 0
    }
}

/// One item type row.
#[derive(Clone, Debug)]
pub(crate) struct ItemTypeRow(pub(crate) Vec<u8>);

impl ItemTypeRow {
    pub(crate) fn code(&self) -> [u8; 4] {
        [self.0[0], self.0[1], self.0[2], self.0[3]]
    }
    pub(crate) fn equiv1(&self) -> i16 {
        i16_at(&self.0, 4)
    }
    pub(crate) fn equiv2(&self) -> i16 {
        i16_at(&self.0, 6)
    }
    pub(crate) fn shoots(&self) -> i16 {
        i16_at(&self.0, 0x0C)
    }
    pub(crate) fn quiver(&self) -> i16 {
        i16_at(&self.0, 0x0E)
    }
    pub(crate) fn throwable(&self) -> bool {
        self.0[0x10] != 0
    }
    pub(crate) fn magic(&self) -> bool {
        self.0[0x14] != 0
    }
    pub(crate) fn rare(&self) -> bool {
        self.0[0x15] != 0
    }
    pub(crate) fn normal(&self) -> bool {
        self.0[0x16] != 0
    }
    pub(crate) fn beltable(&self) -> bool {
        self.0[0x19] != 0
    }
    /// `body`, `bodyloc1`, `bodyloc2`.
    pub(crate) fn body(&self) -> (u8, u8, u8) {
        (self.0[0x09], self.0[0x0A], self.0[0x0B])
    }
    pub(crate) fn autostack(&self) -> bool {
        self.0[0x13] != 0
    }
    pub(crate) fn max_sock(&self) -> [u8; 3] {
        [self.0[0x1A], self.0[0x1B], self.0[0x1C]]
    }
    /// Automatic treasure class flag at 0x1D.
    pub(crate) fn treasure_class(&self) -> bool {
        self.0[0x1D] != 0
    }
    pub(crate) fn rarity(&self) -> u8 {
        self.0[0x1E]
    }
    pub(crate) fn class(&self) -> u8 {
        self.0[0x21]
    }
    pub(crate) fn staff_mods(&self) -> u8 {
        self.0[0x1F]
    }
    pub(crate) fn var_inv_gfx(&self) -> u8 {
        self.0[0x23]
    }
}

/// One item quality ratio row.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ItemRatio {
    pub(crate) unique: [i32; 3],
    pub(crate) rare: [i32; 3],
    pub(crate) set: [i32; 3],
    pub(crate) magic: [i32; 3],
    pub(crate) hi_quality: [i32; 2],
    pub(crate) normal: [i32; 2],
    pub(crate) version: u16,
    pub(crate) uber: u8,
    pub(crate) class_specific: u8,
}

/// The link name and base code of one UniqueItems or SetItems row.
#[derive(Clone, Debug)]
pub(crate) struct NamedItem {
    pub(crate) name: Vec<u8>,
    pub(crate) code: u32,
    pub(crate) row: Vec<u8>,
}

/// Save encoding offsets for value shift (0x18), bit count (0x19), bias (0x1C) and parameter width
/// (0x24).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct StatSave {
    pub(crate) val_shift: u8,
    pub(crate) save_bits: u8,
    pub(crate) save_add: i32,
    pub(crate) save_param_bits: i32,
    /// Stat flags (0x04).
    pub(crate) flags: u32,
    /// Network value and parameter widths (0x08 and 0x09).
    pub(crate) send_bits: u8,
    pub(crate) send_param_bits: u8,
    /// Character save value width (`CSvBits`, 0x0A).
    pub(crate) csv_bits: u8,
    /// `maxstat` (0x32).
    pub(crate) max_stat: u16,
}

#[test]
fn item_save_values_fit_the_biased_field_without_wrapping() {
    let field = StatSave { save_bits: 6, ..StatSave::default() };
    assert_eq!(field.fit(64), 63);
    assert_eq!(field.fit(63), 63);
    let biased = StatSave { save_add: 10, ..field };
    assert_eq!(biased.fit(-11), -10);
    assert_eq!(biased.fit(53), 53);
    assert_eq!(biased.fit(54), 53);
    let wide = StatSave { save_bits: 32, ..biased };
    assert_eq!(wide.fit(i32::MIN), i32::MIN);
    assert_eq!(wide.fit(i32::MAX), i32::MAX);
}

impl StatSave {
    /// The nearest value the item record field can store. A field without a width or 32 bits wide holds any value.
    pub(crate) fn fit(&self, value: i32) -> i32 {
        if !(1..32).contains(&self.save_bits) {
            return value;
        }
        let low = -i64::from(self.save_add);
        i64::from(value).clamp(low, low + (1i64 << self.save_bits) - 1) as i32
    }

    /// Flag bit 1 selects signed clamping for state updates.
    pub(crate) fn signed(&self) -> bool {
        self.flags & 2 != 0
    }

    /// The `Saved` flag (bit 12) with a character save width: the stat persists in the character
    /// save.
    pub(crate) fn character_saved(&self) -> bool {
        self.flags & (1 << 12) != 0 && (1..=32).contains(&self.csv_bits)
    }

    /// Largest value the character save field holds (`CSvSigned`, bit 13, halves it) that a base
    /// stat keeps as an `i32`.
    pub(crate) fn character_save_max(&self) -> i64 {
        let bits = self.csv_bits.clamp(1, 32);
        let max = if self.flags & (1 << 13) != 0 { (1i64 << (bits - 1)) - 1 } else { (1i64 << bits) - 1 };
        max.min(i64::from(i32::MAX))
    }
}

/// One compiled extended treasure class row.
#[derive(Clone, Debug)]
pub(crate) struct TreasureClassExRow {
    pub(crate) name: Vec<u8>,
    pub(crate) picks: i32,
    pub(crate) group: i16,
    pub(crate) level: i16,
    /// magic, rare, set, unique, 0x30, 0x32 (`(&magic)[0..6]`).
    pub(crate) chances: [i16; 6],
    pub(crate) nodrop: i32,
    pub(crate) items: Vec<(Vec<u8>, i32)>,
}

impl AffixTables {
    fn parse(bytes: &ItemTableBytes<'_>, stat_cost_row0: Option<&[u8]>, roster: PlayerClasses) -> io::Result<Self> {
        let suffix = rows(bytes.magicsuffix, "magicsuffix.bin", MAGICAFFIX_STRIDE)?;
        let prefix = rows(bytes.magicprefix, "magicprefix.bin", MAGICAFFIX_STRIDE)?;
        let auto = rows(bytes.automagic, "automagic.bin", MAGICAFFIX_STRIDE)?;
        let (prefix_start, automagic_start) = (suffix.len(), suffix.len() + prefix.len());
        let magic = suffix.into_iter().chain(prefix).chain(auto).map(MagicAffix).collect();
        let rare_suffix = rows(bytes.raresuffix, "raresuffix.bin", RAREAFFIX_STRIDE)?;
        let rare_prefix = rows(bytes.rareprefix, "rareprefix.bin", RAREAFFIX_STRIDE)?;
        let rare_prefix_start = rare_suffix.len();
        let rare = rare_suffix.into_iter().chain(rare_prefix).map(RareAffix).collect();
        let properties = rows(bytes.properties, "properties.bin", PROPERTIES_STRIDE)?.into_iter().map(PropertyRow).collect();
        let quality_items = rows(bytes.qualityitems, "qualityitems.bin", QUALITYITEMS_STRIDE)?;
        let low_quality_count = rows(bytes.lowqualityitems, "lowqualityitems.bin", LOWQUALITYITEMS_STRIDE)?.len();
        let books = rows(bytes.books, "books.bin", BOOKS_STRIDE)?.iter().map(|r| (u32_at(r, 0x18), u32_at(r, 0x1C))).collect();
        let skills: Vec<SkillRow> = rows(bytes.skills, "skills.bin", SKILLS_STRIDE)?
            .iter()
            .map(|r| SkillRow { class: r[0x0C] as i8, itypea1: i16_at(r, 0x18), max_level: i16_at(r, 0x12C), req_level: i16_at(r, 0x174) })
            .collect();
        // Charged skill bit count from row 0 at offset 0x140. Use six if out of range.
        let mut charged_bits = stat_cost_row0.map_or(0, |r| i32_at(r, 0x140));
        if charged_bits <= 0 || charged_bits > 8 {
            charged_bits = 6;
        }
        let charged_bits = charged_bits as u32;
        let book_skills = rows(bytes.books, "books.bin", BOOKS_STRIDE)?.iter().map(|r| (i32_at(r, 0x08), i32_at(r, 0x0C))).collect();
        let mut tables = Self::assemble(magic, prefix_start, automagic_start, rare, rare_prefix_start, properties, quality_items, low_quality_count, books, skills, charged_bits, roster);
        tables.book_skills = book_skills;
        tables.book_spells = rows(bytes.books, "books.bin", BOOKS_STRIDE)?.iter().map(|r| (r[0x02] as i8, i32_at(r, 0x04))).collect();
        Ok(tables)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn assemble(
        magic: Vec<MagicAffix>,
        prefix_start: usize,
        automagic_start: usize,
        rare: Vec<RareAffix>,
        rare_prefix_start: usize,
        properties: Vec<PropertyRow>,
        quality_items: Vec<Vec<u8>>,
        low_quality_count: usize,
        books: Vec<(u32, u32)>,
        skills: Vec<SkillRow>,
        charged_bits: u32,
        roster: PlayerClasses,
    ) -> Self {
        let mut class_skills = vec![Vec::new(); roster.count()];
        for (id, skill) in skills.iter().enumerate() {
            if let Some(ids) = class_skills.get_mut(skill.class as usize) {
                ids.push(id as i32);
            }
        }
        Self {
            magic,
            prefix_start,
            automagic_start,
            rare,
            rare_prefix_start,
            properties,
            quality_items,
            low_quality_count,
            books,
            book_skills: Vec::new(),
            book_spells: Vec::new(),
            skills,
            charged_bits,
            charged_mask: (1 << charged_bits) - 1,
            class_skills,
        }
    }
}

/// All item tables of one game.
#[derive(Clone, Debug)]
pub(crate) struct ItemTables {
    pub(crate) items: Vec<ItemRow>,
    pub(crate) weapons: usize,
    pub(crate) armor: usize,
    pub(crate) types: Vec<ItemTypeRow>,
    native: Option<native::NativeItems>,
    /// Row `t` sets bit `j` if type `t` equals or derives from `j`.
    equivalence: Vec<u32>,
    row_dwords: usize,
    pub(crate) ratios: Vec<ItemRatio>,
    pub(crate) uniques: Vec<NamedItem>,
    pub(crate) sets: Vec<NamedItem>,
    pub(super) native_drops: Option<super::native_drop::DropRules>,
    pub(crate) treasure_ex: Vec<TreasureClassExRow>,
    pub(crate) stat_save: Vec<StatSave>,
    /// Belt box counts with low resolution rows first.
    pub(crate) belt_boxes: Vec<u8>,
    /// Grid records in the installed layout's original order.
    pub(crate) inventory_grids: InventoryGrids,
    /// The affix generation tables.
    pub(crate) affix: AffixTables,
    /// Rune recipes loaded alongside the item tables.
    pub(crate) runes: Vec<super::runeword::RuneRow>,
    /// ItemStatCost rows with derived formula metadata.
    pub(crate) stat_costs: Vec<super::statlist::StatCost>,
    /// Gem rows and their item class lookup.
    pub(crate) gems: Vec<Vec<u8>>,
    pub(crate) gem_offsets: std::collections::BTreeMap<i32, usize>,
    /// Set rows with membership assigned during loading.
    pub(crate) set_defs: Vec<SetDef>,
}

/// Set member count, eight partial bonus slots from 0x10 and eight full bonus slots from 0x90.
#[derive(Clone, Debug, Default)]
pub(crate) struct SetDef {
    pub(crate) version: u16,
    pub(crate) items_count: i32,
    pub(crate) partial: Vec<Property>,
    pub(crate) full: Vec<Property>,
}

/// Link gems to item classes and assign up to six members per set in setitems order.
pub(crate) fn parse_gems_and_sets(tables: &mut ItemTables, gems: &[u8], sets: &[u8]) -> io::Result<()> {
    tables.gems = rows(gems, "gems.bin", GEMS_STRIDE)?;
    tables.gem_offsets.clear();
    for (g, row) in tables.gems.iter().enumerate() {
        // The compiled item code field contains the linked class ID.
        let class = i32_at(row, 0x28);
        if class >= 0 {
            tables.gem_offsets.insert(class, g);
        }
    }
    tables.set_defs = rows(sets, "sets.bin", SETS_STRIDE)?
        .iter()
        .map(|r| SetDef {
            version: u16_at(r, 4),
            items_count: 0,
            partial: (0..8).map(|k| Property::at(r, 0x10 + 16 * k)).collect(),
            full: (0..8).map(|k| Property::at(r, 0x90 + 16 * k)).collect(),
        })
        .collect();
    for item in &mut tables.sets {
        let set = i16_at(&item.row, 0x2C);
        let Some(def) = usize::try_from(set).ok().and_then(|s| tables.set_defs.get_mut(s)) else { continue };
        if def.items_count < 6 {
            let slot = def.items_count as i16;
            item.row[0x2E..0x30].copy_from_slice(&slot.to_le_bytes());
            def.items_count += 1;
        }
    }
    Ok(())
}

/// Magic affix row (0x90) with version 0x22, modifiers 0x24, spawnable 0x54, level 0x58, group
/// 0x5C, maximum level 0x60, rare 0x64, class restriction 0x66, included types 0x6A, excluded types
/// 0x78 and frequency 0x82.
#[derive(Clone, Debug)]
pub(crate) struct MagicAffix(pub(crate) Vec<u8>);

impl MagicAffix {
    pub(crate) fn version(&self) -> u16 {
        u16_at(&self.0, 0x22)
    }
    pub(crate) fn property(&self, k: usize) -> Property {
        Property::at(&self.0, 0x24 + 16 * k)
    }
    pub(crate) fn spawnable(&self) -> bool {
        self.0[0x54] != 0
    }
    pub(crate) fn level(&self) -> i32 {
        i32_at(&self.0, 0x58)
    }
    pub(crate) fn group(&self) -> i32 {
        i32_at(&self.0, 0x5C)
    }
    pub(crate) fn max_level(&self) -> i32 {
        i32_at(&self.0, 0x60)
    }
    pub(crate) fn rare(&self) -> bool {
        self.0[0x64] != 0
    }
    pub(crate) fn class_specific(&self) -> i8 {
        self.0[0x66] as i8
    }
    /// `levelreq`, `class_`, `classlevelreq`.
    pub(crate) fn level_req(&self) -> u8 {
        self.0[0x65]
    }
    pub(crate) fn class(&self) -> u8 {
        self.0[0x67]
    }
    pub(crate) fn class_level_req(&self) -> u8 {
        self.0[0x68]
    }
    pub(crate) fn include_type(&self, k: usize) -> i16 {
        i16_at(&self.0, 0x6A + 2 * k)
    }
    pub(crate) fn exclude_type(&self, k: usize) -> i16 {
        i16_at(&self.0, 0x78 + 2 * k)
    }
    pub(crate) fn frequency(&self) -> u8 {
        self.0[0x82]
    }
}

/// Rare affix row (0x48) with version 0x0E, seven included types at 0x10 and four excluded types at
/// 0x1E.
#[derive(Clone, Debug)]
pub(crate) struct RareAffix(pub(crate) Vec<u8>);

impl RareAffix {
    pub(crate) fn version(&self) -> u16 {
        u16_at(&self.0, 0x0E)
    }
    pub(crate) fn include_type(&self, k: usize) -> i16 {
        i16_at(&self.0, 0x10 + 2 * k)
    }
    pub(crate) fn exclude_type(&self, k: usize) -> i16 {
        i16_at(&self.0, 0x1E + 2 * k)
    }
}

/// Skill fields used by item generation.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SkillRow {
    pub(crate) class: i8,
    pub(crate) itypea1: i16,
    pub(crate) max_level: i16,
    pub(crate) req_level: i16,
}

/// Affix, property, quality, book and skill tables.
#[derive(Clone, Debug, Default)]
pub(crate) struct AffixTables {
    /// One-based IDs index suffixes, then prefixes, then automatic affixes.
    pub(crate) magic: Vec<MagicAffix>,
    pub(crate) prefix_start: usize,
    pub(crate) automagic_start: usize,
    /// Rare suffix rows, then rare prefix rows.
    pub(crate) rare: Vec<RareAffix>,
    pub(crate) rare_prefix_start: usize,
    pub(crate) properties: Vec<PropertyRow>,
    pub(crate) quality_items: Vec<Vec<u8>>,
    pub(crate) low_quality_count: usize,
    /// `(scrollspellcode, bookspellcode)` per books row.
    pub(crate) books: Vec<(u32, u32)>,
    /// Scroll and tome skill IDs for each book row.
    pub(crate) book_skills: Vec<(i32, i32)>,
    /// Spell icon and spell ID at 0x02 and 0x04 of each book row.
    pub(crate) book_spells: Vec<(i8, i32)>,
    pub(crate) skills: Vec<SkillRow>,
    /// Charged skill level width and mask.
    pub(crate) charged_bits: u32,
    pub(crate) charged_mask: u32,
    /// Skill IDs for each class in ascending order.
    pub(crate) class_skills: Vec<Vec<i32>>,
}

impl AffixTables {
    /// Look up a magic affix by its one-based ID.
    pub(crate) fn magic_line(&self, id: u16) -> Option<&MagicAffix> {
        let id = usize::from(id);
        if id == 0 { None } else { self.magic.get(id - 1) }
    }
    pub(crate) fn skill(&self, id: i32) -> Option<&SkillRow> {
        self.skills.get(usize::try_from(id).ok()?)
    }
    /// Level required to learn the skill.
    pub(crate) fn req_level(&self, id: i32) -> i32 {
        self.skill(id).map_or(0x7FFF_FFFF, |s| i32::from(s.req_level))
    }
    /// Maximum level for the skill.
    pub(crate) fn max_level(&self, id: i32) -> i32 {
        self.skill(id).map(|s| i32::from(s.max_level)).filter(|&m| m > 0).unwrap_or(0x14)
    }
}

fn rows(bytes: &[u8], name: &str, stride: usize) -> io::Result<Vec<Vec<u8>>> {
    let (_, records) = table_records(bytes, name, stride)?;
    Ok(records.chunks_exact(stride).map(<[u8]>::to_vec).collect())
}

/// The raw members [`ItemTables::parse`] reads, in a fixed order.
pub(crate) struct ItemTableBytes<'a> {
    pub(crate) weapons: &'a [u8],
    pub(crate) armor: &'a [u8],
    pub(crate) misc: &'a [u8],
    pub(crate) itemtypes: &'a [u8],
    pub(crate) itemratio: &'a [u8],
    pub(crate) uniqueitems: &'a [u8],
    pub(crate) setitems: &'a [u8],
    pub(crate) treasureclassex: &'a [u8],
    pub(crate) itemstatcost: &'a [u8],
    pub(crate) belts: &'a [u8],
    pub(crate) inventory: &'a [u8],
    pub(crate) inventory_layout: Layout,
    pub(crate) magicsuffix: &'a [u8],
    pub(crate) magicprefix: &'a [u8],
    pub(crate) automagic: &'a [u8],
    pub(crate) raresuffix: &'a [u8],
    pub(crate) rareprefix: &'a [u8],
    pub(crate) properties: &'a [u8],
    pub(crate) qualityitems: &'a [u8],
    pub(crate) lowqualityitems: &'a [u8],
    pub(crate) books: &'a [u8],
    pub(crate) skills: &'a [u8],
}

impl ItemTables {
    pub(crate) fn base_rarity(&self, row: &ItemRow) -> u16 {
        if self.native_drops.is_some() { row.native_rarity() } else { u16::from(row.0[0xFC]) }
    }

    pub(crate) fn parse(bytes: &ItemTableBytes<'_>, roster: PlayerClasses) -> io::Result<Self> {
        let weapons = rows(bytes.weapons, "weapons.bin", ITEMS_STRIDE)?;
        let armor = rows(bytes.armor, "armor.bin", ITEMS_STRIDE)?;
        let misc = rows(bytes.misc, "misc.bin", ITEMS_STRIDE)?;
        let (nw, na) = (weapons.len(), armor.len());
        let items = weapons.into_iter().chain(armor).chain(misc).map(ItemRow).collect();
        let types: Vec<ItemTypeRow> =
            rows(bytes.itemtypes, "itemtypes.bin", ITEMTYPES_STRIDE)?.into_iter().map(ItemTypeRow).collect();
        let ratios = rows(bytes.itemratio, "itemratio.bin", ITEMRATIO_STRIDE)?
            .iter()
            .map(|r| ItemRatio {
                unique: [i32_at(r, 0), i32_at(r, 4), i32_at(r, 8)],
                rare: [i32_at(r, 0x0C), i32_at(r, 0x10), i32_at(r, 0x14)],
                set: [i32_at(r, 0x18), i32_at(r, 0x1C), i32_at(r, 0x20)],
                magic: [i32_at(r, 0x24), i32_at(r, 0x28), i32_at(r, 0x2C)],
                hi_quality: [i32_at(r, 0x30), i32_at(r, 0x34)],
                normal: [i32_at(r, 0x38), i32_at(r, 0x3C)],
                version: u16_at(r, 0x40),
                uber: r[0x42],
                class_specific: r[0x43],
            })
            .collect();
        let named = |rows: Vec<Vec<u8>>| -> Vec<NamedItem> {
            rows.into_iter()
                .map(|r| NamedItem { name: c_str(&r, 2, 0x20).to_vec(), code: u32_at(&r, 0x28), row: r })
                .collect()
        };
        let uniques = named(rows(bytes.uniqueitems, "uniqueitems.bin", UNIQUEITEMS_STRIDE)?);
        let sets = named(rows(bytes.setitems, "setitems.bin", SETITEMS_STRIDE)?);
        let treasure_ex = rows(bytes.treasureclassex, "treasureclassex.bin", TREASURECLASSEX_STRIDE)?
            .iter()
            .map(|r| TreasureClassExRow {
                name: c_str(r, 0, 0x20).to_vec(),
                picks: i32_at(r, 0x20),
                group: i16_at(r, 0x24),
                level: i16_at(r, 0x26),
                chances: std::array::from_fn(|k| i16_at(r, 0x28 + 2 * k)),
                nodrop: i32_at(r, 0x34),
                items: (0..10).map(|k| (c_str(r, 0x38 + 0x40 * k, 0x40).to_vec(), i32_at(r, 0x2B8 + 4 * k))).collect(),
            })
            .collect();
        let stat_save = rows(bytes.itemstatcost, "itemstatcost.bin", ITEMSTATCOST_STRIDE)?
            .iter()
            .map(|r| StatSave {
                val_shift: r[0x18],
                save_bits: r[0x19],
                save_add: i32_at(r, 0x1C),
                save_param_bits: i32_at(r, 0x24),
                flags: u32_at(r, 0x04),
                send_bits: r[0x08],
                send_param_bits: r[0x09],
                csv_bits: r[0x0A],
                max_stat: u16_at(r, 0x32),
            })
            .collect();
        let belt_boxes = rows(bytes.belts, "belts.bin", BELTS_STRIDE)?.iter().map(|r| r[4]).collect();
        let inventory_grids = InventoryGrids::from_bin(bytes.inventory, bytes.inventory_layout)?;
        let stat_cost_rows = rows(bytes.itemstatcost, "itemstatcost.bin", ITEMSTATCOST_STRIDE)?;
        let affix = AffixTables::parse(bytes, stat_cost_rows.first().map(Vec::as_slice), roster)?;
        let mut tables = Self {
            items,
            weapons: nw,
            armor: na,
            types,
            native: None,
            equivalence: Vec::new(),
            row_dwords: 0,
            ratios,
            uniques,
            sets,
            native_drops: None,
            treasure_ex,
            stat_save,
            belt_boxes,
            inventory_grids,
            affix,
            runes: Vec::new(),
            stat_costs: super::statlist::build_stat_costs(&stat_cost_rows),
            gems: Vec::new(),
            gem_offsets: std::collections::BTreeMap::new(),
            set_defs: Vec::new(),
        };
        tables.build_equivalence();
        Ok(tables)
    }

    /// Tables built from in-memory rows (test vectors); the other tables stay empty.
    #[cfg(test)]
    pub(crate) fn synthetic(items: Vec<ItemRow>, types: Vec<ItemTypeRow>, ratios: Vec<ItemRatio>) -> Self {
        let n = items.len();
        let mut tables = Self {
            items,
            weapons: n,
            armor: 0,
            types,
            native: None,
            equivalence: Vec::new(),
            row_dwords: 0,
            ratios,
            uniques: Vec::new(),
            sets: Vec::new(),
            native_drops: None,
            treasure_ex: Vec::new(),
            stat_save: Vec::new(),
            belt_boxes: Vec::new(),
            inventory_grids: InventoryGrids::default(),
            affix: AffixTables { class_skills: vec![Vec::new(); PlayerClasses::Legacy.count()], ..Default::default() },
            runes: Vec::new(),
            stat_costs: Vec::new(),
            gems: Vec::new(),
            gem_offsets: std::collections::BTreeMap::new(),
            set_defs: Vec::new(),
        };
        tables.build_equivalence();
        tables
    }

    /// Build the ancestry bitmap for each type.
    fn build_equivalence(&mut self) {
        let n = self.types.len();
        self.row_dwords = n.div_ceil(32);
        self.equivalence = vec![0; n * self.row_dwords];
        for t in 0..n {
            for j in 0..n {
                if self.check_type_recursive(t as i32, j as i32) {
                    self.equivalence[self.row_dwords * t + (j >> 5)] |= 1 << (j & 31);
                }
            }
        }
    }

    /// Follow parent types recursively.
    fn check_type_recursive(&self, item_type: i32, target: i32) -> bool {
        if target <= 0 {
            return true;
        }
        let n = self.types.len() as i32;
        if item_type <= 0 || item_type >= n {
            return false;
        }
        let mut stack = vec![item_type];
        while let Some(current) = stack.pop() {
            if current == target {
                return true;
            }
            if current >= n {
                return false;
            }
            if stack.len() > 0x7C {
                return false;
            }
            let row = &self.types[current as usize];
            if row.equiv1() > 0 {
                stack.push(i32::from(row.equiv1()));
                if row.equiv2() != 0 {
                    stack.push(i32::from(row.equiv2()));
                }
            }
        }
        false
    }

    /// Test item type equivalence.
    pub(crate) fn equivalent(&self, item_type: i32, target: i32) -> bool {
        let n = self.types.len() as i32;
        if item_type < 0 || item_type >= n || target < 0 || target >= n {
            return false;
        }
        self.equivalence[self.row_dwords * item_type as usize + (target as usize >> 5)] & (1 << (target & 31)) != 0
    }

    pub(crate) fn item(&self, class: i32) -> Option<&ItemRow> {
        self.items.get(usize::try_from(class).ok()?)
    }

    pub(crate) fn item_type_row(&self, item_type: i32) -> Option<&ItemTypeRow> {
        self.types.get(usize::try_from(item_type).ok()?)
    }

    /// Check both types for the class, skipping the secondary type only when zero.
    pub(crate) fn class_is(&self, class: i32, item_type: i32) -> bool {
        let n = self.types.len() as i32;
        if item_type < 0 || item_type >= n {
            return false;
        }
        let Some(row) = self.item(class) else { return false };
        let t1 = row.item_type();
        if !(0..n).contains(&t1) {
            return false;
        }
        if self.equivalent(t1, item_type) {
            return true;
        }
        let t2 = row.item_type2();
        if t2 != item_type::NONE1 && t2 < n {
            return self.equivalent(t2, item_type);
        }
        false
    }

    /// Check membership using the secondary type only when positive.
    pub(crate) fn is_a(&self, class: i32, item_type: i32) -> bool {
        let n = self.types.len() as i32;
        if item_type < 0 || item_type >= n {
            return false;
        }
        let Some(row) = self.item(class) else { return false };
        if self.equivalent(row.item_type(), item_type) {
            return true;
        }
        let t2 = row.item_type2();
        t2 > 0 && t2 < n && self.equivalent(t2, item_type)
    }

    /// Return the first class with the requested code.
    pub(crate) fn class_from_code(&self, code: u32) -> Option<i32> {
        self.items.iter().position(|row| row.code() == code).map(|i| i as i32)
    }

    /// An empty class column is 0xFF. Legacy data also treats ordinal seven as unrestricted.
    pub(crate) fn restricted_class(&self, item_type: i32) -> Option<u8> {
        let class = self.item_type_row(item_type)?.class();
        (usize::from(class) < self.affix.class_skills.len()).then_some(class)
    }

    /// Check the item's class restriction.
    pub(crate) fn has_class(&self, class: i32) -> bool {
        let row = self.item(class).expect("TableItemsCheckIfHasClass on a missing row");
        self.restricted_class(row.item_type()).is_some()
    }

    /// Check whether the base item has an upgrade.
    pub(crate) fn upgradeable(&self, class: i32) -> bool {
        if !self.class_is(class, item_type::ANY_ARMOR) && !self.class_is(class, item_type::WEAPON) {
            return false;
        }
        let row = self.item(class).expect("item row");
        if !(row.uber_code() == row.code() || row.ultra_code() == row.code()) {
            return false;
        }
        if row.item_type() == item_type::MISSILE_POTION {
            return false;
        }
        !row.quest()
    }

    /// Select the item quality ratio row.
    pub(crate) fn quality_ratio(&self, class: i32) -> Option<&ItemRatio> {
        let has_class = u8::from(self.has_class(class));
        let upgradeable = u8::from(self.upgradeable(class));
        let mut best: Option<usize> = None;
        let mut best_min: u32 = u32::MAX;
        for (index, ratio) in self.ratios.iter().enumerate() {
            // Compare the version byte as a signed integer so the initial unsigned sentinel sorts
            // as -1.
            if has_class == ratio.class_specific && upgradeable == ratio.uber {
                let min = u32::from(ratio.version);
                if ratio.version <= 100 && (min as i32) >= (best_min as i32) {
                    best_min = min;
                    best = Some(index);
                }
            }
        }
        best.map(|index| &self.ratios[index])
    }
}
