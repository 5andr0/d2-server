//! Build the save header's appearance and color arrays from active equipment, body components and
//! item palettes.

use std::collections::HashMap;

use d2_items::{item_codec::{ F_SOCKETED, MODE_EQUIP, Q_MAGIC, Q_RARE, Q_SET, Q_UNIQUE, }};
use d2_save::item_save::type_is;
use d2_tables::table::Table;
use crate::data_source::DataSource;
use crate::monster::states::{STATES_MEMBER, STATES_STRIDE, StateMask};

use crate::preset_resources::table_records;

use super::save_file::{InventoryImage, ItemImage};

/// Reserve appearance slots by item type record index before inserting equipment graphics.
const STATIC_SLOT_TYPES: [u16; 282] = [
    1, 1, 1, 1, 37, 37, 37, 37, 37, 37, 37, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 2, 2,
    2, 2, 16, 16, 16, 15, 15, 15, 19, 19, 19, 37, 2, 2, 25, 25, 25, 29, 43, 30, 30, 36, 28, 30, 30,
    36, 31, 31, 30, 30, 38, 38, 38, 38, 32, 32, 32, 32, 33, 33, 33, 30, 30, 33, 33, 33, 33, 27, 27,
    27, 27, 26, 26, 26, 26, 28, 34, 28, 28, 34, 31, 34, 34, 35, 35, 43, 29, 30, 36, 24, 38, 38, 42,
    32, 30, 30, 30, 33, 27, 27, 27, 27, 26, 28, 34, 28, 35, 35, 1, 3, 3, 2, 3, 40, 40, 19, 19, 16,
    16, 15, 15, 30, 28, 43, 29, 3, 28, 28, 36, 36, 30, 30, 32, 32, 33, 33, 33, 34, 34, 32, 33, 24,
    24, 26, 26, 36, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 25, 25, 25, 25, 36, 24, 24, 24, 36, 36,
    36, 36, 36, 36, 36, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 32, 32, 32, 32, 42,
    43, 42, 43, 33, 33, 33, 33, 33, 33, 33, 33, 33, 33, 34, 34, 34, 34, 34, 34, 26, 26, 26, 26, 26,
    27, 27, 27, 27, 27, 27, 27, 27, 35, 35, 35, 35, 37, 37, 37, 37, 37, 37, 37, 3, 3, 3, 3, 3, 3, 3,
    3, 3, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 16, 16, 16, 16, 16, 15, 15, 15, 15, 15, 19, 19, 19,
    19, 19, 37, 2, 2, 36,
];
/// Item type indices used to build the table and select colors.
const TYPE_ARMOR: usize = 3;
const TYPE_GEM: usize = 20;
const TYPE_HELM: usize = 37;
const TYPE_WEAPON: usize = 45;
const TYPE_ANY_ARMOR: usize = 50;
const TYPE_ANY_SHIELD: usize = 51;
const TYPE_CIRCLET: usize = 75;
/// The fixed torso entries the build seeds before reading items.
const FIXED_SLOTS: [&[u8; 4]; 3] = [b"lit ", b"med ", b"hvy "];
const TABLE_SLOTS: usize = 0x100;
const BODY_HEAD: u32 = 1;
const BODY_TORSO: u32 = 3;
const BODY_RIGHT_ARM: u32 = 4;
const BODY_LEFT_ARM: u32 = 5;
/// Active body slots are `1..=10`. Slots 11 and 12 hold the inactive weapon set.
const BODY_SLOTS: u32 = 10;
const COMPONENTS: usize = 16;
const CLASS_BARBARIAN: u8 = 4;
const CLASS_ASSASSIN: u8 = 6;
/// Broken items cannot supply a usable weapon.
const ITEMFLAG_BROKEN: u32 = 0x0000_0100;
/// Disabled items cannot supply a usable weapon.
const ITEMFLAG_DISABLED: u32 = 0x0000_4000;

/// Four-byte weapon class tokens.
const WCLASS_HTH: [u8; 4] = *b"hth ";
const WCLASS_BOW: [u8; 4] = *b"bow ";
const WCLASS_XBW: [u8; 4] = *b"xbw ";
const WCLASS_1HS: [u8; 4] = *b"1hs ";
const WCLASS_1HT: [u8; 4] = *b"1ht ";
const WCLASS_HT1: [u8; 4] = *b"ht1 ";
const WCLASS_HT2: [u8; 4] = *b"ht2 ";
const WCLASS_1JS: [u8; 4] = *b"1js ";
const WCLASS_1JT: [u8; 4] = *b"1jt ";
const WCLASS_1SS: [u8; 4] = *b"1ss ";
const WCLASS_1ST: [u8; 4] = *b"1st ";

/// Compiled table record sizes in bytes.
const ITEMS_BIN_STRIDE: usize = 0x1A8;
const MAGICAFFIX_BIN_STRIDE: usize = 0x90;
const UNIQUEITEMS_BIN_STRIDE: usize = 0x14C;
const SETITEMS_BIN_STRIDE: usize = 0x1B8;
const GEMS_BIN_STRIDE: usize = 0xC0;
const ARMTYPE_BIN_STRIDE: usize = 0x34;
const CHARSTATS_BIN_STRIDE: usize = 0xC4;

/// Appearance fields from an item and its socketed children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ItemAppearanceData {
    pub(super) flags: u32,
    pub(super) ilvl: u32,
    /// Quality codes range from 1 to 9 in order of low, normal, superior, magic, set, rare,
    /// unique, crafted and tempered.
    pub(super) quality: u32,
    /// 1-based `magicprefix` indices (`0` = none), before adding `prefix_start`.
    pub(super) magic_prefixes: [u16; 3],
    /// 1-based `magicsuffix` indices (`0` = none).
    pub(super) magic_suffixes: [u16; 3],
    /// 1-based `automagic` index (`0` = none), before adding `automagic_start`.
    pub(super) auto_magic: u16,
    /// Zero-based `uniqueitems` or `setitems` record index.
    pub(super) file_index: Option<u16>,
    /// Space-padded item code of the first socketed child, if present.
    pub(super) first_socket: Option<[u8; 4]>,
}

impl Default for ItemAppearanceData {
    fn default() -> Self {
        Self {
            flags: 0,
            ilvl: 1,
            quality: 2,
            magic_prefixes: [0; 3],
            magic_suffixes: [0; 3],
            auto_magic: 0,
            file_index: None,
            first_socket: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AppearanceItem {
    /// Zero-based index across weapons, armor and miscellaneous items in that order.
    class_id: usize,
    component: u8,
    gfx_index: u8,
    weapon_class: [u8; 4],
    two_handed_weapon_class: [u8; 4],
    two_handed: bool,
    one_or_two_handed: bool,
    is_weapon: bool,
    circlet: bool,
    is_gem: bool,
    /// Body components in `[rArm, lArm, torso, legs, rSPad, lSPad]` order.
    body_components: [u8; 6],
    /// Palette selector from `Transform`.
    transform: u8,
    /// States with a valid item transform matching either of the item's types.
    color_states: StateMask,
    /// Whether the item can hold socketed items (`hasinv`).
    has_inv: bool,
    /// Base socket limit from `gemsockets`.
    gem_sockets: u8,
    /// `[MaxSock1, MaxSock25, MaxSock40]` from `itemtypes.txt` for this item's primary `type`.
    max_sock: [u8; 3],
}

/// Optional color, arm type and class tables for resolving equipment appearance.
#[cfg(test)]
#[derive(Default)]
pub(super) struct ColorTables<'a> {
    pub(super) states_bin: Option<&'a [u8]>,
    pub(super) arm_type: Option<&'a Table>,
    pub(super) char_stats: Option<&'a Table>,
    pub(super) colors: Option<&'a Table>,
    pub(super) magic_suffix: Option<&'a Table>,
    pub(super) magic_prefix: Option<&'a Table>,
    pub(super) auto_magic: Option<&'a Table>,
    pub(super) unique_items: Option<&'a Table>,
    pub(super) set_items: Option<&'a Table>,
    pub(super) gems: Option<&'a Table>,
}

/// Item types, base graphics and palette data for saved character appearance.
pub(super) struct AppearanceTable {
    items: HashMap<[u8; 4], AppearanceItem>,
    /// Slots `1..0xff` map item and alternate graphics codes to appearance indices.
    slots: Vec<[u8; 4]>,
    /// Arm type tokens in index order are `"lit "`, `"med "` and `"hvy "`.
    arm_types: Vec<[u8; 4]>,
    /// Default weapon class (`basewclass`) by player class.
    class_base_wclass: Vec<[u8; 4]>,
    /// Affix `transformcolor` values in suffix, prefix and automagic order. 0xff means no color.
    magic_affix_colors: Vec<u8>,
    prefix_start: usize,
    automagic_start: usize,
    /// Unique item `chrtransform` values. Negative values mean no color.
    unique_colors: Vec<i8>,
    /// Set item `chrtransform` values. Negative values mean no color.
    set_colors: Vec<i8>,
    /// Gem palette transform by item code.
    gem_transforms: HashMap<[u8; 4], u8>,
}

fn code_word(cell: &str) -> [u8; 4] {
    let cell = cell.trim();
    let mut code = [0; 4];
    if !cell.is_empty() && cell.len() <= 4 {
        code = *b"    ";
        code[..cell.len()].copy_from_slice(cell.as_bytes());
    }
    code
}

fn parse_bin_rows<'a>(bytes: &'a [u8], name: &str, stride: usize) -> Option<Vec<&'a [u8]>> {
    let (_, data) = table_records(bytes, name, stride).ok()?;
    Some(data.chunks_exact(stride).collect())
}

fn read_archive_bytes(archives: &mut DataSource, member: &str) -> Option<Vec<u8>> {
    archives.read_gameplay(member).ok().flatten().map(|m| m.bytes)
}

fn read_archive_table(archives: &mut DataSource, name: &str) -> Option<Table> {
    let path = format!(r"data\global\excel\{name}");
    let text = archives.read(&path).ok().flatten()?;
    Some(Table::parse(name, &text.bytes))
}

fn color_code_map(colors: &Table) -> HashMap<[u8; 4], i8> {
    let mut map = HashMap::new();
    for (index, row) in colors.records().into_iter().enumerate() {
        let code = code_word(colors.get(row, "Code"));
        if code != [0; 4] && index <= i8::MAX as usize {
            map.entry(code).or_insert(index as i8);
        }
    }
    map
}

fn lookup_color_i8(cell: &str, colors: &HashMap<[u8; 4], i8>) -> i8 {
    let code = code_word(cell);
    if code == [0; 4] {
        return -1;
    }
    colors.get(&code).copied().unwrap_or(-1)
}

impl AppearanceTable {
    /// Build from text tables plus optional color/armtype/charstats tables.
    #[cfg(test)]
    pub(super) fn from_tables_with_colors(
        item_types: &Table,
        weapons: &Table,
        armor: &Table,
        misc: &Table,
        extra: &ColorTables<'_>,
    ) -> Result<Self, String> {
        let mut table = Self::build_base(item_types, weapons, armor, misc, extra.states_bin)?;
        if let Some(arm_type) = extra.arm_type {
            let tokens: Vec<[u8; 4]> = arm_type
                .records()
                .into_iter()
                .map(|row| code_word(arm_type.get(row, "Token")))
                .collect();
            if !tokens.is_empty() {
                table.arm_types = tokens;
            }
        }
        if let Some(char_stats) = extra.char_stats {
            let classes: Vec<[u8; 4]> = char_stats
                .records()
                .into_iter()
                .map(|row| {
                    let word = code_word(char_stats.get(row, "baseWClass"));
                    if word == [0; 4] { WCLASS_HTH } else { word }
                })
                .collect();
            if !classes.is_empty() {
                table.class_base_wclass = classes;
            }
        }
        let color_map = extra.colors.map(color_code_map).unwrap_or_default();
        if extra.magic_suffix.is_some()
            || extra.magic_prefix.is_some()
            || extra.auto_magic.is_some()
        {
            let read_affix = |t: Option<&Table>| -> Vec<u8> {
                t.map(|t| {
                    t.records()
                        .into_iter()
                        .map(|row| lookup_color_i8(t.get(row, "transformcolor"), &color_map) as u8)
                        .collect()
                })
                .unwrap_or_default()
            };
            let suffix = read_affix(extra.magic_suffix);
            let prefix = read_affix(extra.magic_prefix);
            let auto = read_affix(extra.auto_magic);
            table.prefix_start = suffix.len();
            table.automagic_start = suffix.len() + prefix.len();
            table.magic_affix_colors = suffix.into_iter().chain(prefix).chain(auto).collect();
        }
        if let Some(uniques) = extra.unique_items {
            table.unique_colors = uniques
                .records()
                .into_iter()
                .map(|row| lookup_color_i8(uniques.get(row, "chrtransform"), &color_map))
                .collect();
        }
        if let Some(sets) = extra.set_items {
            table.set_colors = sets
                .records()
                .into_iter()
                .map(|row| lookup_color_i8(sets.get(row, "chrtransform"), &color_map))
                .collect();
        }
        if let Some(gems) = extra.gems {
            for row in gems.records() {
                let code = code_word(gems.get(row, "code"));
                if code != [0; 4] {
                    let cell = gems.get(row, "transform").trim();
                    let transform = if cell.is_empty() {
                        0xff
                    } else {
                        cell.parse::<i32>().map_or(0xff, |v| v as i8 as u8)
                    };
                    table.gem_transforms.insert(code, transform);
                }
            }
        }
        Ok(table)
    }

    /// Prefer compiled tables to preserve record indices for affixes, unique and set items, gems,
    /// arm types and class stats. Use text tables when the compiled members are absent.
    pub(super) fn from_archives(
        archives: &mut DataSource,
        item_types: &Table,
        weapons: &Table,
        armor: &Table,
        misc: &Table,
    ) -> Result<Self, String> {
        let states = read_archive_bytes(archives, STATES_MEMBER);
        let mut table = Self::build_base(item_types, weapons, armor, misc, states.as_deref())?;
        let colors_txt = read_archive_table(archives, "colors.txt");
        let color_map = colors_txt.as_ref().map(color_code_map).unwrap_or_default();

        // armtype.bin (stride 0x34, token at 0x20..0x24) -> armtype.txt -> default.
        if let Some(bytes) = read_archive_bytes(archives, r"data\global\excel\armtype.bin")
            && let Some(rows) = parse_bin_rows(&bytes, "armtype.bin", ARMTYPE_BIN_STRIDE)
            && !rows.is_empty()
        {
            table.arm_types = rows
                .into_iter()
                .map(|row| row[0x20..0x24].try_into().unwrap())
                .collect();
        } else if let Some(arm_type) = read_archive_table(archives, "armtype.txt") {
            let tokens: Vec<[u8; 4]> = arm_type
                .records()
                .into_iter()
                .map(|row| code_word(arm_type.get(row, "Token")))
                .collect();
            if !tokens.is_empty() {
                table.arm_types = tokens;
            }
        }

        // charstats.bin (stride 0xC4, basewclass at 0x4C..0x50) -> charstats.txt -> default.
        if let Some(bytes) = read_archive_bytes(archives, r"data\global\excel\charstats.bin")
            && let Some(rows) = parse_bin_rows(&bytes, "charstats.bin", CHARSTATS_BIN_STRIDE)
            && !rows.is_empty()
        {
            table.class_base_wclass = rows
                .into_iter()
                .map(|row| {
                    let word: [u8; 4] = row[0x4C..0x50].try_into().unwrap();
                    if word == [0; 4] { WCLASS_HTH } else { word }
                })
                .collect();
        } else if let Some(char_stats) = read_archive_table(archives, "charstats.txt") {
            let classes: Vec<[u8; 4]> = char_stats
                .records()
                .into_iter()
                .map(|row| {
                    let word = code_word(char_stats.get(row, "baseWClass"));
                    if word == [0; 4] { WCLASS_HTH } else { word }
                })
                .collect();
            if !classes.is_empty() {
                table.class_base_wclass = classes;
            }
        }

        // Magic affixes: magicsuffix.bin ++ magicprefix.bin ++ automagic.bin (stride 0x90, transformcolor at 0x56).
        let bin_affixes = (|| {
            let suf_bytes = read_archive_bytes(archives, r"data\global\excel\magicsuffix.bin")?;
            let pre_bytes = read_archive_bytes(archives, r"data\global\excel\magicprefix.bin")?;
            let aut_bytes = read_archive_bytes(archives, r"data\global\excel\automagic.bin")?;
            let suf = parse_bin_rows(&suf_bytes, "magicsuffix.bin", MAGICAFFIX_BIN_STRIDE)?;
            let pre = parse_bin_rows(&pre_bytes, "magicprefix.bin", MAGICAFFIX_BIN_STRIDE)?;
            let aut = parse_bin_rows(&aut_bytes, "automagic.bin", MAGICAFFIX_BIN_STRIDE)?;
            let prefix_start = suf.len();
            let automagic_start = suf.len() + pre.len();
            let colors: Vec<u8> = suf
                .into_iter()
                .chain(pre)
                .chain(aut)
                .map(|row| row[0x56])
                .collect();
            Some((colors, prefix_start, automagic_start))
        })();
        if let Some((colors, prefix_start, automagic_start)) = bin_affixes {
            table.magic_affix_colors = colors;
            table.prefix_start = prefix_start;
            table.automagic_start = automagic_start;
        } else if colors_txt.is_some() {
            let read_txt = |archives: &mut DataSource, name: &str| -> Vec<u8> {
                read_archive_table(archives, name)
                    .map(|t| {
                        t.records()
                            .into_iter()
                            .map(|row| {
                                lookup_color_i8(t.get(row, "transformcolor"), &color_map) as u8
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let suf = read_txt(archives, "magicsuffix.txt");
            let pre = read_txt(archives, "magicprefix.txt");
            let aut = read_txt(archives, "automagic.txt");
            table.prefix_start = suf.len();
            table.automagic_start = suf.len() + pre.len();
            table.magic_affix_colors = suf.into_iter().chain(pre).chain(aut).collect();
        }

        // uniqueitems.bin (stride 0x14C, chrtransform at 0x38).
        if let Some(bytes) = read_archive_bytes(archives, r"data\global\excel\uniqueitems.bin")
            && let Some(rows) = parse_bin_rows(&bytes, "uniqueitems.bin", UNIQUEITEMS_BIN_STRIDE)
        {
            table.unique_colors = rows.into_iter().map(|row| row[0x38] as i8).collect();
        } else if let Some(uniques) = read_archive_table(archives, "uniqueitems.txt") {
            table.unique_colors = uniques
                .records()
                .into_iter()
                .map(|row| lookup_color_i8(uniques.get(row, "chrtransform"), &color_map))
                .collect();
        }

        // setitems.bin (stride 0x1B8, chrtransform at 0x40).
        if let Some(bytes) = read_archive_bytes(archives, r"data\global\excel\setitems.bin")
            && let Some(rows) = parse_bin_rows(&bytes, "setitems.bin", SETITEMS_BIN_STRIDE)
        {
            table.set_colors = rows.into_iter().map(|row| row[0x40] as i8).collect();
        } else if let Some(sets) = read_archive_table(archives, "setitems.txt") {
            table.set_colors = sets
                .records()
                .into_iter()
                .map(|row| lookup_color_i8(sets.get(row, "chrtransform"), &color_map))
                .collect();
        }

        // gems.bin (stride 0xC0, code item class_id at 0x28..0x2C, transform at 0x2F).
        let bin_gems = (|| {
            let gems_bytes = read_archive_bytes(archives, r"data\global\excel\gems.bin")?;
            let weapons_bytes = read_archive_bytes(archives, r"data\global\excel\weapons.bin")?;
            let armor_bytes = read_archive_bytes(archives, r"data\global\excel\armor.bin")?;
            let misc_bytes = read_archive_bytes(archives, r"data\global\excel\misc.bin")?;
            let gem_rows = parse_bin_rows(&gems_bytes, "gems.bin", GEMS_BIN_STRIDE)?;
            let mut codes_by_class = Vec::new();
            for (bytes, name) in [
                (&weapons_bytes, "weapons.bin"),
                (&armor_bytes, "armor.bin"),
                (&misc_bytes, "misc.bin"),
            ] {
                for row in parse_bin_rows(bytes, name, ITEMS_BIN_STRIDE)? {
                    codes_by_class.push(<[u8; 4]>::try_from(&row[0x80..0x84]).unwrap());
                }
            }
            let mut map = HashMap::new();
            for row in gem_rows {
                let class_id = i32::from_le_bytes(row[0x28..0x2C].try_into().unwrap());
                if let Ok(index) = usize::try_from(class_id)
                    && let Some(&code) = codes_by_class.get(index)
                    && code != [0; 4]
                {
                    map.insert(code, row[0x2F]);
                }
            }
            Some(map)
        })();
        if let Some(map) = bin_gems {
            table.gem_transforms = map;
        } else if let Some(gems) = read_archive_table(archives, "gems.txt") {
            for row in gems.records() {
                let code = code_word(gems.get(row, "code"));
                if code != [0; 4] {
                    let cell = gems.get(row, "transform").trim();
                    let transform = if cell.is_empty() {
                        0xff
                    } else {
                        cell.parse::<i32>().map_or(0xff, |v| v as i8 as u8)
                    };
                    table.gem_transforms.insert(code, transform);
                }
            }
        }

        Ok(table)
    }

    fn build_base(
        item_types: &Table,
        weapons: &Table,
        armor: &Table,
        misc: &Table,
        states: Option<&[u8]>,
    ) -> Result<Self, String> {
        let type_rows = item_types.records();
        let type_codes: Vec<&str> = type_rows
            .iter()
            .map(|row| item_types.get(row, "Code"))
            .collect();
        let mut equivalents: HashMap<&str, Vec<String>> = HashMap::new();
        let mut type_max_sock: HashMap<&str, [u8; 3]> = HashMap::new();
        for (row, code) in type_rows.iter().zip(&type_codes) {
            if code.is_empty() || equivalents.contains_key(code) {
                continue;
            }
            equivalents.insert(
                code,
                ["Equiv1", "Equiv2"]
                    .into_iter()
                    .map(|column| item_types.get(row, column).to_owned())
                    .filter(|equivalent| !equivalent.is_empty())
                    .collect(),
            );
            type_max_sock.insert(
                code,
                [
                    item_types.int(row, "MaxSock1").clamp(0, 0xff) as u8,
                    item_types.int(row, "MaxSock25").clamp(0, 0xff) as u8,
                    item_types.int(row, "MaxSock40").clamp(0, 0xff) as u8,
                ],
            );
        }
        let code_of = |index: usize| -> Result<&str, String> {
            type_codes
                .get(index)
                .copied()
                .filter(|code| !code.is_empty())
                .ok_or_else(|| format!("itemtypes.txt has no record {index}"))
        };
        let [armor_type, helm, weapon, any_armor, any_shield, circlet] = [
            TYPE_ARMOR,
            TYPE_HELM,
            TYPE_WEAPON,
            TYPE_ANY_ARMOR,
            TYPE_ANY_SHIELD,
            TYPE_CIRCLET,
        ]
        .map(code_of);
        let (armor_type, helm, weapon, any_armor, any_shield, circlet) =
            (armor_type?, helm?, weapon?, any_armor?, any_shield?, circlet?);
        let gem_type = type_codes.get(TYPE_GEM).copied().unwrap_or("");
        // Match equivalent item types by code. An empty code has no type.
        let is_a = |kind: &str, target: &str| {
            !kind.is_empty()
                && !target.is_empty()
                && type_is(kind, target, |code| equivalents.get(code).map(Vec::as_slice))
        };
        // The live state bits use compiled row indices. A nonpositive item type or an
        // out-of-range palette row cannot override an item's own color.
        let overrides: Vec<_> = states
            .and_then(|bytes| parse_bin_rows(bytes, "states.bin", STATES_STRIDE))
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .filter_map(|(state, row)| {
                let kind = i16::from_le_bytes([row[0x2a], row[0x2b]]);
                if kind <= 0 || row[0x2c] >= 0x15 {
                    return None;
                }
                Some((state, *type_codes.get(kind as usize)?))
            })
            .collect();
        let static_type = |slot: usize| -> &str {
            STATIC_SLOT_TYPES
                .get(slot)
                .and_then(|&index| type_codes.get(usize::from(index)).copied())
                .unwrap_or("")
        };

        struct Base {
            color_states: StateMask,
            class_id: usize,
            code: [u8; 4],
            alt: [u8; 4],
            kind: String,
            component: u8,
            weapon_class: [u8; 4],
            two_handed_weapon_class: [u8; 4],
            two_handed: bool,
            one_or_two_handed: bool,
            body_components: [u8; 6],
            transform: u8,
            has_inv: bool,
            gem_sockets: u8,
            max_sock: [u8; 3],
        }
        let mut bases = Vec::new();
        for table in [weapons, armor, misc] {
            for row in table.records() {
                let kind = table.get(row, "type").to_owned();
                let secondary = table.get(row, "type2");
                let mut color_states = StateMask::default();
                for &(state, target) in &overrides {
                    if let Some(word) = color_states.get_mut(state / 32)
                        && (is_a(&kind, target) || is_a(secondary, target))
                    {
                        *word |= 1 << (state % 32);
                    }
                }
                let max_sock = type_max_sock.get(kind.as_str()).copied().unwrap_or([0; 3]);
                bases.push(Base {
                    color_states,
                    class_id: bases.len(),
                    code: code_word(table.get(row, "code")),
                    alt: code_word(table.get(row, "alternategfx")),
                    kind,
                    component: table.int(row, "component").clamp(0, 0xff) as u8,
                    weapon_class: code_word(table.get(row, "wclass")),
                    two_handed_weapon_class: code_word(table.get(row, "2handedwclass")),
                    two_handed: table.int(row, "2handed") != 0,
                    one_or_two_handed: table.int(row, "1or2handed") != 0,
                    body_components: [
                        table.int(row, "rArm").clamp(0, 0xff) as u8,
                        table.int(row, "lArm").clamp(0, 0xff) as u8,
                        table.int(row, "Torso").clamp(0, 0xff) as u8,
                        table.int(row, "Legs").clamp(0, 0xff) as u8,
                        table.int(row, "rSPad").clamp(0, 0xff) as u8,
                        table.int(row, "lSPad").clamp(0, 0xff) as u8,
                    ],
                    transform: table.int(row, "Transform").clamp(0, 0xff) as u8,
                    has_inv: table.int(row, "hasinv") != 0,
                    gem_sockets: table.int(row, "gemsockets").clamp(0, 0xff) as u8,
                    max_sock,
                });
            }
        }

        let mut slots = vec![[0_u8; 4]; TABLE_SLOTS * 2];
        for (index, code) in FIXED_SLOTS.into_iter().enumerate() {
            slots[index + 1] = *code;
        }
        let mut count = FIXED_SLOTS.len() + 1;
        for base in &bases {
            let id = if base.alt == [0; 4] { base.code } else { base.alt };
            let kind = base.kind.as_str();
            let equippable = !(!is_a(kind, weapon)
                && !is_a(kind, armor_type)
                && !is_a(kind, any_shield)
                && !is_a(kind, helm)
                || is_a(kind, circlet));
            if slots[..count].contains(&id) || !equippable {
                continue;
            }
            let mut slot = count;
            while (is_a(static_type(slot), weapon) && is_a(kind, weapon))
                || (is_a(static_type(slot), any_armor) && is_a(kind, any_armor))
                || slots[slot] != [0; 4]
            {
                slot += 1;
                if slot >= slots.len() {
                    break;
                }
            }
            if slot >= 0xff {
                slot = count;
            }
            slots[slot] = id;
            if slot == count {
                count += 1;
            }
        }

        let gfx_index = |code: [u8; 4], alt: [u8; 4]| -> u8 {
            for (index, slot) in slots.iter().enumerate().take(0xff).skip(1) {
                if *slot == alt || *slot == code {
                    return index as u8;
                }
            }
            0
        };
        let mut items = HashMap::new();
        for base in &bases {
            if base.code == [0; 4] {
                continue;
            }
            items.entry(base.code).or_insert_with(|| AppearanceItem {
                color_states: base.color_states,
                class_id: base.class_id,
                component: base.component,
                gfx_index: gfx_index(base.code, base.alt),
                weapon_class: base.weapon_class,
                two_handed_weapon_class: base.two_handed_weapon_class,
                two_handed: base.two_handed,
                one_or_two_handed: base.one_or_two_handed,
                is_weapon: is_a(&base.kind, weapon),
                circlet: is_a(&base.kind, circlet),
                is_gem: is_a(&base.kind, gem_type),
                body_components: base.body_components,
                transform: base.transform,
                has_inv: base.has_inv,
                gem_sockets: base.gem_sockets,
                max_sock: base.max_sock,
            });
        }
        Ok(Self {
            items,
            slots,
            arm_types: FIXED_SLOTS.iter().map(|s| **s).collect(),
            class_base_wclass: vec![WCLASS_HTH; 7],
            magic_affix_colors: Vec::new(),
            prefix_start: 0,
            automagic_start: 0,
            unique_colors: Vec::new(),
            set_colors: Vec::new(),
            gem_transforms: HashMap::new(),
        })
    }

    /// Return the first slot matching either graphics code, or zero if neither matches.
    fn gfx_index(&self, code: [u8; 4], alt: [u8; 4]) -> u8 {
        for (index, slot) in self.slots.iter().enumerate().take(0xff).skip(1) {
            if *slot == alt || *slot == code {
                return index as u8;
            }
        }
        0
    }

    fn item(&self, image: &ItemImage) -> Option<&AppearanceItem> {
        self.items.get(&image.code)
    }

    fn item_by_code(&self, code: [u8; 4]) -> Option<&AppearanceItem> {
        self.items.get(&code)
    }

    /// Look up a one-based affix index, treating `transformcolor` 0xff as absent.
    fn magic_affix_color(&self, one_based_idx: usize) -> Option<u8> {
        one_based_idx
            .checked_sub(1)
            .and_then(|i| self.magic_affix_colors.get(i).copied())
            .filter(|&color| color != 0xff)
    }

    fn write_color(&self, out: &mut u8, item: &ItemImage, facts: &AppearanceItem, states: &StateMask) {
        // A state selects a palette without writing a packed color. The caller still
        // increments the current byte, so a fresh 0xff slot wraps to zero.
        let color = if facts.color_states.iter().zip(states).any(|(mask, active)| mask & active != 0) {
            valid_transform(facts.transform).then_some(*out)
        } else {
            self.item_color(item, facts)
        };
        *out = color.map_or(0xff, |value| value.wrapping_add(1));
    }

    /// Return the packed palette byte for the item's own color.
    fn item_color(&self, item: &ItemImage, facts: &AppearanceItem) -> Option<u8> {
        let data = &item.appearance_data;
        let check_automagic = || -> Option<u8> {
            let idx = usize::from(data.auto_magic);
            let combined = (idx > 0).then(|| idx + self.automagic_start)?;
            let color = self.magic_affix_color(combined)?;
            palette_color_byte(facts.transform, i32::from(color))
        };

        match data.quality {
            Q_MAGIC | Q_RARE => {
                // Check all three suffixes first, then all three prefixes, then the automatic
                // affix.
                for &suffix in &data.magic_suffixes {
                    if let Some(color) = self.magic_affix_color(usize::from(suffix)) {
                        return palette_color_byte(facts.transform, i32::from(color));
                    }
                }
                for &prefix in &data.magic_prefixes {
                    let idx = usize::from(prefix);
                    if idx > 0
                        && let Some(color) = self.magic_affix_color(idx + self.prefix_start)
                    {
                        return palette_color_byte(facts.transform, i32::from(color));
                    }
                }
                check_automagic()
            }
            Q_UNIQUE => {
                let idx = usize::from(data.file_index?);
                let color = *self.unique_colors.get(idx)?;
                if color < 0 {
                    return None;
                }
                palette_color_byte(facts.transform, i32::from(color))
            }
            Q_SET => {
                let idx = usize::from(data.file_index?);
                let color = *self.set_colors.get(idx)?;
                if color < 0 {
                    return None;
                }
                palette_color_byte(facts.transform, i32::from(color))
            }
            _ => {
                // For other qualities, try the first socketed gem when sockets are allowed, then
                // the automatic affix.
                if facts.has_inv
                    && max_sock_count(facts, data.ilvl) > 0
                    && data.flags & F_SOCKETED != 0
                    && let Some(socket_code) = data.first_socket
                    && let Some(socket_facts) = self.item_by_code(socket_code)
                    && socket_facts.is_gem
                    && let Some(&transform) = self.gem_transforms.get(&socket_code)
                {
                    return palette_color_byte(facts.transform, i32::from(transform));
                }
                check_automagic()
            }
        }
    }
}

fn valid_transform(transform: u8) -> bool {
    matches!(transform, 1 | 2 | 5 | 6 | 7 | 8)
}

/// Pack a supported transform with a five-bit palette color.
fn palette_color_byte(transform: u8, color: i32) -> Option<u8> {
    if !valid_transform(transform) || !(0..0x15).contains(&color) {
        return None;
    }
    Some((transform << 5).wrapping_add((color as u8) & 0x1f))
}

/// Cap the base socket count by the item type's level bracket.
fn max_sock_count(facts: &AppearanceItem, ilvl: u32) -> u8 {
    let type_cap = if ilvl <= 25 {
        facts.max_sock[0]
    } else if ilvl <= 40 {
        facts.max_sock[1]
    } else {
        facts.max_sock[2]
    };
    facts.gem_sockets.min(type_cap)
}

/// Both broken and disabled items fail the usability check.
fn not_broken_or_disabled(item: &ItemImage) -> bool {
    item.appearance_data.flags & (ITEMFLAG_BROKEN | ITEMFLAG_DISABLED) == 0
}

/// Map the weapon token to an animation class, defaulting to zero.
fn weapon_anim_class(wclass: [u8; 4]) -> u8 {
    match wclass {
        WCLASS_BOW => 1,
        WCLASS_1HS => 2,
        WCLASS_1HT => 3,
        [b's', b't', b'f', b' '] => 4,
        [b'2', b'h', b's', b' '] => 5,
        [b'2', b'h', b't', b' '] => 6,
        WCLASS_XBW => 7,
        WCLASS_HT1 => 12,
        _ => 0,
    }
}

/// A Barbarian uses a versatile weapon two-handed when alone and one-handed with both arms
/// occupied.
fn weapon_handedness(
    class_id: u8,
    right_arm: Option<&ItemImage>,
    left_arm: Option<&ItemImage>,
    table: &AppearanceTable,
) -> i32 {
    let barb_1or2 = |item: &ItemImage| -> bool {
        class_id == CLASS_BARBARIAN && table.item(item).is_some_and(|f| f.one_or_two_handed)
    };
    let two_handed = |item: &ItemImage| -> bool {
        table.item(item).is_some_and(|f| f.two_handed)
    };
    match (left_arm, right_arm) {
        (Some(left), Some(right)) => {
            if barb_1or2(left) || barb_1or2(right) {
                1
            } else if two_handed(left) || two_handed(right) {
                2
            } else {
                -1
            }
        }
        (Some(left), None) => {
            if two_handed(left) || barb_1or2(left) {
                2
            } else {
                -1
            }
        }
        (None, Some(right)) => {
            if two_handed(right) || barb_1or2(right) {
                2
            } else {
                -1
            }
        }
        (None, None) => -1,
    }
}

/// Resolve the living player's weapon class from equipped weapons and class defaults.
fn resolve_player_weapon_class(
    class_id: u8,
    right_arm: Option<&ItemImage>,
    left_arm: Option<&ItemImage>,
    primary: Option<&ItemImage>,
    table: &AppearanceTable,
) -> [u8; 4] {
    let base_wclass = table
        .class_base_wclass
        .get(usize::from(class_id))
        .copied()
        .unwrap_or(WCLASS_HTH);

    let mut equipped: Option<(&ItemImage, &AppearanceItem)> = None;
    if let Some(right) = right_arm
        && not_broken_or_disabled(right)
        && let Some(facts) = table.item(right)
        && matches!(facts.component, 5 | 6)
    {
        equipped = Some((right, facts));
    } else if let Some(left) = left_arm
        && not_broken_or_disabled(left)
        && let Some(facts) = table.item(left)
    {
        equipped = Some((left, facts));
    }

    let Some((_, eq_facts)) = equipped else {
        return base_wclass;
    };
    if !matches!(eq_facts.component, 5 | 6) {
        return base_wclass;
    }

    let valid_right = right_arm.filter(|item| not_broken_or_disabled(item));
    let valid_left = left_arm.filter(|item| not_broken_or_disabled(item));
    let both_weapons = valid_right
        .and_then(|item| table.item(item))
        .is_some_and(|f| f.is_weapon)
        && valid_left
            .and_then(|item| table.item(item))
            .is_some_and(|f| f.is_weapon);
    if both_weapons {
        if class_id == CLASS_BARBARIAN {
            let r = valid_right.unwrap();
            let l = valid_left.unwrap();
            let primary_item = primary.unwrap_or(r);
            let secondary_item = if std::ptr::eq(r, primary_item) { l } else { r };
            let r_anim = table
                .item(primary_item)
                .map_or(0, |f| weapon_anim_class(f.weapon_class));
            let l_anim = table
                .item(secondary_item)
                .map_or(0, |f| weapon_anim_class(f.weapon_class));
            return match (r_anim, l_anim) {
                (2, 3) => WCLASS_1JS,
                (3, 3) => WCLASS_1JT,
                (3, 2) => WCLASS_1ST,
                _ => WCLASS_1SS,
            };
        }
        if class_id == CLASS_ASSASSIN {
            return WCLASS_HT2;
        }
    }

    if weapon_handedness(class_id, right_arm, left_arm, table) == 2 {
        eq_facts.two_handed_weapon_class
    } else {
        eq_facts.weapon_class
    }
}

/// Map the six torso armor slots to indices in `[rArm, lArm, torso, legs, rSPad, lSPad]`.
const TORSO_BODY_PARTS: [(usize, usize); 6] = [
    (1, 2), // TR -> torso
    (2, 3), // LG -> legs
    (3, 0), // RA -> right arm
    (4, 1), // LA -> left arm
    (8, 4), // S1 -> right shoulder
    (9, 5), // S2 -> left shoulder
];

/// Fill the header's two 16-byte arrays, leaving unused entries at 0xff.
pub(super) fn appearance(
    items: &InventoryImage,
    class_id: u8,
    table: &AppearanceTable,
    states: &StateMask,
) -> [u8; 32] {
    let worn: Vec<&ItemImage> = items
        .carried
        .iter()
        .filter(|item| item.mode == MODE_EQUIP)
        .collect();
    let primary = items.primary_arm().and_then(|location| {
        worn.iter()
            .copied()
            .find(|item| item.body_loc == location)
    });

    // Visit active body slots in order, skipping weapon-swap slots 11 and 12.
    let mut cells: Vec<&ItemImage> = worn
        .iter()
        .copied()
        .filter(|item| (1..=BODY_SLOTS).contains(&item.body_loc))
        .collect();
    cells.sort_by_key(|item| item.body_loc);

    let grid_at = |loc: u32| -> Option<&ItemImage> {
        cells.iter().copied().find(|item| item.body_loc == loc)
    };
    let right_arm_slot = grid_at(BODY_RIGHT_ARM);
    let left_arm_slot = grid_at(BODY_LEFT_ARM);

    // Match weapons by primary or secondary hand and other items by component.
    let find_worn = |kind: u8| -> Option<&ItemImage> {
        for &item in &cells {
            let Some(facts) = table.item(item) else {
                continue;
            };
            let anim = weapon_anim_class(facts.weapon_class);
            if matches!(anim, 2 | 3 | 12) {
                let is_primary = primary.is_some_and(|weapon| std::ptr::eq(weapon, item));
                if (kind == 6 && !is_primary) || (kind == 5 && is_primary) {
                    return Some(item);
                }
            } else if facts.component == kind {
                return Some(item);
            }
        }
        None
    };
    let right = find_worn(5);
    let left = find_worn(6);
    let resolved_wclass =
        resolve_player_weapon_class(class_id, right_arm_slot, left_arm_slot, primary, table);

    let mut arrays = [0xff; 32];
    for item in worn {
        let Some(facts) = table.item(item) else {
            continue;
        };
        match item.body_loc {
            BODY_HEAD | BODY_RIGHT_ARM | BODY_LEFT_ARM => {
                if facts.circlet {
                    continue;
                }
                let mut component = usize::from(facts.component);
                if facts.gfx_index == 0 {
                    if component < COMPONENTS {
                        arrays[component] = 0xff;
                        arrays[COMPONENTS + component] = 0xff;
                    }
                    continue;
                }
                if right.is_some_and(|found| std::ptr::eq(found, item)) {
                    component = 5;
                } else if left.is_some_and(|found| std::ptr::eq(found, item)) {
                    component = 6;
                } else if component >= COMPONENTS {
                    continue;
                }
                arrays[component] = facts.gfx_index;

                // Adjust weapon graphics for the resolved hand arrangement.
                if matches!(item.body_loc, BODY_RIGHT_ARM | BODY_LEFT_ARM) {
                    if resolved_wclass == WCLASS_XBW {
                        if matches!(facts.component, 5 | 6)
                            && let Some(offhand) = right
                            && let Some(off_facts) = table.item(offhand)
                        {
                            if off_facts.gfx_index == 0 {
                                arrays[6] = 0xff;
                                arrays[COMPONENTS + 6] = 0xff;
                            } else {
                                arrays[6] = off_facts.gfx_index;
                            }
                        }
                    } else if resolved_wclass == WCLASS_BOW
                        && facts.component == 6
                        && let Some(lit_facts) = table.item_by_code(*b"lit ")
                    {
                        if lit_facts.gfx_index == 0 {
                            arrays[5] = 0xff;
                            arrays[COMPONENTS + 5] = 0xff;
                        } else {
                            arrays[5] = lit_facts.gfx_index;
                        }
                    }
                }

                table.write_color(&mut arrays[COMPONENTS + component], item, facts, states);
            }
            BODY_TORSO => {
                // Apply torso armor to each covered body component.
                for (part_idx, comp_idx) in TORSO_BODY_PARTS {
                    let arm_type_idx = usize::from(facts.body_components[comp_idx]);
                    let alt_gfx = if facts.class_id == 0 {
                        0
                    } else {
                        table
                            .arm_types
                            .get(arm_type_idx)
                            .map_or(0, |&token| table.gfx_index(token, token))
                    };
                    if alt_gfx == 0 {
                        arrays[part_idx] = 0xff;
                        arrays[COMPONENTS + part_idx] = 0xff;
                    } else {
                        arrays[part_idx] = alt_gfx;
                        table.write_color(&mut arrays[COMPONENTS + part_idx], item, facts, states);
                    }
                }
            }
            _ => continue,
        }
    }
    arrays
}
