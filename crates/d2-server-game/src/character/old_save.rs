//! Character saves of versions 0x5C to 0x5F. Their character stats, skill ranks and item records are read with
//! the rules of their own version and written again as a version-96 save, which then loads like any other save.
//! The rewritten item records hold what the version-96 item writer keeps of the loaded items: values wider than a
//! current field are cut or clamped as that writer cuts or clamps them. Failed inventory records are left out,
//! but a saved Iron Golem requires its item and every socket filler to load.

use std::collections::{BTreeMap, HashMap};
use std::io;

use d2_items::item_codec::{
    self as codec, Ear, Extended, F_COMPACT, F_EAR, F_JUSTSAVED, F_LOWQUALITY, F_NEW, F_PERSONALIZED, F_RUNEWORD,
    F_SOCKETED, Item, ItemSaveData, NormalData, Quality, Stat,
};
use d2_save::item_save::ItemSaveTables;
use d2_save::save_header::{HEADER_LEN, MAGIC, checksum};
use d2_save::save_sections::{
    CharStat, CharacterSectionError, CountedCharacterSections, SKILL_COUNT, STATS_OFFSET, encode_stats,
    read_npc_introductions, read_quests, read_waypoints,
};
use d2_tables::table::Table;

use crate::data_source::DataSource;

#[cfg(test)]
mod tests;

/// The first and last save versions this module rewrites.
pub(crate) const FIRST_VERSION: u32 = 0x5c;
pub(crate) const LAST_VERSION: u32 = 0x5f;
const CURRENT_VERSION: u32 = d2_save::save_header::VERSION;

/// Load refusal codes of the sections this module reads.
pub(crate) mod refusal {
    pub(crate) const HEADER: u32 = 0x0e;
    pub(crate) const QUESTS: u32 = 0x02;
    pub(crate) const WAYPOINTS: u32 = 0x03;
    pub(crate) const INTRO: u32 = 0x0b;
    pub(crate) const STATS: u32 = 0x04;
    pub(crate) const SKILLS: u32 = 0x05;
    pub(crate) const ITEMS: u32 = 0x07;
    pub(crate) const CORPSE: u32 = 0x08;
    pub(crate) const HIRELING: u32 = 0x0a;
}

const ITEM_SERVER: u32 = 0x8_0000;
const ITEM_CRUDE: u32 = F_LOWQUALITY;

const STAT_STRENGTH: u32 = 0;
const STAT_ENERGY: u32 = 1;
const STAT_DEXTERITY: u32 = 2;
const STAT_VITALITY: u32 = 3;
const STAT_MAXHP: u32 = 7;
const STAT_MAXMANA: u32 = 9;
const STAT_MAXDAMAGE_PERCENT: u32 = 17;
const STAT_MINDAMAGE_PERCENT: u32 = 18;
const STAT_ARMORCLASS: u32 = 31;
const STAT_FIREMIN: u32 = 48;
const STAT_FIREMAX: u32 = 49;
const STAT_LIGHTMIN: u32 = 50;
const STAT_LIGHTMAX: u32 = 51;
const STAT_MAGICMIN: u32 = 52;
const STAT_MAGICMAX: u32 = 53;
const STAT_COLDMIN: u32 = 54;
const STAT_COLDMAX: u32 = 55;
const STAT_COLDLENGTH: u32 = 56;
const STAT_POISONMIN: u32 = 57;
const STAT_POISONMAX: u32 = 58;
const STAT_POISONLENGTH: u32 = 59;
const STAT_DURABILITY: u32 = 72;
const STAT_MAXDURABILITY: u32 = 73;
const STAT_ADDCLASSSKILLS: u32 = 83;
const STAT_SINGLESKILL: u32 = 107;
const STAT_ELEMSKILL: u32 = 126;
const STAT_ALLSKILLS: u32 = 127;
const STAT_FREEZE: u32 = 134;
const STAT_ADDSKILL_TAB: u32 = 188;
const STAT_NUMSOCKETS: u32 = 194;
const STAT_SKILLONATTACK: u32 = 195;
const STAT_SKILLONHIT: u32 = 198;
const STAT_SKILLONGETHIT: u32 = 201;
const STAT_CHARGED: u32 = 204;
const STAT_POISON_COUNT: u32 = 326;
const STAT_QUEST_DIFFICULTY: u32 = 356;
const STAT_END: u32 = 0x1ff;

const QUALITY_LOW: u32 = 1;
const QUALITY_NORMAL: u32 = 2;
const QUALITY_SUPERIOR: u32 = 3;
const QUALITY_MAGIC: u32 = 4;
const QUALITY_SET: u32 = 5;
const QUALITY_RARE: u32 = 6;
const QUALITY_UNIQUE: u32 = 7;
const QUALITY_CRAFTED: u32 = 8;
const QUALITY_TEMPERED: u32 = 9;

const MODE_GROUND: u32 = 3;
const MODE_DROPPED: u32 = 5;

/// A refused save: the load refusal code and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) code: u32,
    pub(crate) reason: String,
}

impl Refusal {
    fn new(code: u32, reason: impl Into<String>) -> Self {
        Self { code, reason: reason.into() }
    }

    pub(crate) fn into_io(self) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("save refused with code {:#04x}: {}", self.code, self.reason),
        )
    }
}

/// Whether `bytes` is a save of a version this module rewrites.
pub(crate) fn is_rewritten_version(bytes: &[u8]) -> bool {
    bytes.len() >= 8
        && bytes[..4] == MAGIC
        && (FIRST_VERSION..=LAST_VERSION).contains(&u32::from_le_bytes(bytes[4..8].try_into().unwrap()))
}

#[derive(Clone, Copy, Default)]
struct StatRow {
    valshift: i8,
    save_bits: [u8; 2],
    save_add: [i32; 2],
    param_bits: [i32; 2],
    csv_bits: i8,
    csv_param: i8,
    csv_signed: bool,
}

#[derive(Clone, Copy, Default)]
struct BaseRow {
    compact_save: bool,
    var_inv_gfx: bool,
}

/// The installed tables the rewrite reads.
pub(crate) struct OldSaveTables {
    stats: Vec<StatRow>,
    charged_level_bits: u32,
    bases: HashMap<u32, BaseRow>,
    unique_count: usize,
    set_count: usize,
    /// Per set item row: its item code and its set.
    set_items: Vec<(u32, i32)>,
    prefix_offset: i32,
    automagic_offset: i32,
    skill_desc_valid: Vec<bool>,
}

const ITEMSTATCOST_STRIDE: usize = 0x144;
const UNIQUEITEMS_STRIDE: usize = 0x14c;
const SETS_STRIDE: usize = 0x128;
const SETITEMS_STRIDE: usize = 0x1b8;
const MAGICAFFIX_STRIDE: usize = 0x90;
const SKILLS_STRIDE: usize = 0x23c;
const SKILLDESC_STRIDE: usize = 0x120;
const SKILL_DESC_AT: usize = 0x194;

fn member(archives: &mut DataSource, name: &str) -> io::Result<Vec<u8>> {
    archives
        .read_gameplay(name)
        .map_err(io::Error::other)?
        .map(|member| member.bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
}

fn records<'a>(bytes: &'a [u8], name: &str, stride: usize) -> io::Result<Vec<&'a [u8]>> {
    let count = bytes
        .get(..4)
        .map(|count| u32::from_le_bytes(count.try_into().unwrap()) as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{name} has no record count")))?;
    let body = count
        .checked_mul(stride)
        .and_then(|len| bytes.get(4..4 + len))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{name} is shorter than its records")))?;
    Ok(body.chunks_exact(stride).collect())
}

fn i32_at(row: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(row[at..at + 4].try_into().unwrap())
}

fn code_of(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 4 {
        return None;
    }
    let mut code = *b"    ";
    code[..bytes.len()].copy_from_slice(bytes);
    Some(u32::from_le_bytes(code))
}

impl OldSaveTables {
    pub(crate) fn read(archives: &mut DataSource) -> io::Result<Self> {
        use crate::item::tables::{
            ITEMSTATCOST_MEMBER, MAGICPREFIX_MEMBER, MAGICSUFFIX_MEMBER, SETITEMS_MEMBER, SETS_MEMBER,
            SKILLS_MEMBER, UNIQUEITEMS_MEMBER,
        };
        let stat_bytes = member(archives, ITEMSTATCOST_MEMBER)?;
        let stat_rows = records(&stat_bytes, "itemstatcost.bin", ITEMSTATCOST_STRIDE)?;
        let stats = stat_rows
            .iter()
            .map(|row| StatRow {
                valshift: row[0x18] as i8,
                save_bits: [row[0x19], row[0x1a]],
                save_add: [i32_at(row, 0x1c), i32_at(row, 0x20)],
                param_bits: [i32_at(row, 0x24), i32_at(row, 0x28)],
                csv_bits: row[0x0a] as i8,
                csv_param: row[0x0b] as i8,
                csv_signed: u32::from_le_bytes(row[4..8].try_into().unwrap()) & (1 << 13) != 0,
            })
            .collect();
        let charged_level_bits = match stat_rows.first().map(|row| i32_at(row, 0x140)) {
            Some(bits @ 1..=8) => bits as u32,
            _ => 6,
        };

        let mut bases = HashMap::new();
        let item_types = super::read_excel(archives, "itemtypes.txt")?;
        let mut type_gfx = HashMap::new();
        for row in item_types.records() {
            if let Some(code) = code_of(item_types.get(row, "Code")) {
                type_gfx.insert(code, item_types.int(row, "VarInvGfx") != 0);
            }
        }
        for name in ["weapons.txt", "armor.txt", "misc.txt"] {
            let table: Table = super::read_excel(archives, name)?;
            for row in table.records() {
                let Some(code) = code_of(table.get(row, "code")) else { continue };
                let var_inv_gfx = code_of(table.get(row, "type"))
                    .and_then(|kind| type_gfx.get(&kind).copied())
                    .unwrap_or(false);
                bases.entry(code).or_insert(BaseRow { compact_save: table.int(row, "compactsave") != 0, var_inv_gfx });
            }
        }

        let unique_count = records(&member(archives, UNIQUEITEMS_MEMBER)?, "uniqueitems.bin", UNIQUEITEMS_STRIDE)?.len();
        let set_count = records(&member(archives, SETS_MEMBER)?, "sets.bin", SETS_STRIDE)?.len();
        let set_item_bytes = member(archives, SETITEMS_MEMBER)?;
        let set_items = records(&set_item_bytes, "setitems.bin", SETITEMS_STRIDE)?
            .iter()
            .map(|row| {
                (u32::from_le_bytes(row[0x28..0x2c].try_into().unwrap()), i32::from(i16::from_le_bytes([row[0x2c], row[0x2d]])))
            })
            .collect();
        let suffixes = records(&member(archives, MAGICSUFFIX_MEMBER)?, "magicsuffix.bin", MAGICAFFIX_STRIDE)?.len();
        let prefixes = records(&member(archives, MAGICPREFIX_MEMBER)?, "magicprefix.bin", MAGICAFFIX_STRIDE)?.len();

        let desc_count = records(
            &member(archives, crate::item::skill_select::SKILLDESC_MEMBER)?,
            "skilldesc.bin",
            SKILLDESC_STRIDE,
        )?
        .len();
        let skill_bytes = member(archives, SKILLS_MEMBER)?;
        let skill_desc_valid = records(&skill_bytes, "skills.bin", SKILLS_STRIDE)?
            .iter()
            .map(|row| {
                let desc = i16::from_le_bytes([row[SKILL_DESC_AT], row[SKILL_DESC_AT + 1]]);
                desc >= 0 && (desc as usize) < desc_count
            })
            .collect();

        Ok(Self {
            stats,
            charged_level_bits,
            bases,
            unique_count,
            set_count,
            set_items,
            prefix_offset: suffixes as i32,
            automagic_offset: (suffixes + prefixes) as i32,
            skill_desc_valid,
        })
    }

    fn stat(&self, id: u32) -> Option<&StatRow> {
        self.stats.get(id as usize)
    }

    /// CSvBits and CSvParam of a character stat.
    fn csv_width(&self, id: u32) -> Option<(u32, u32)> {
        let row = self.stat(id)?;
        Some((row.csv_bits.max(0) as u32, row.csv_param.max(0) as u32))
    }

    fn base(&self, code: u32) -> BaseRow {
        self.bases.get(&code).copied().unwrap_or_default()
    }
}

/// Bits in stream order, low bit first.
struct BitReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

#[derive(Debug)]
struct Overrun;

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read(&mut self, bits: u32) -> Result<u32, Overrun> {
        let bits = bits.min(32) as usize;
        if self.pos + bits > self.bytes.len() * 8 {
            return Err(Overrun);
        }
        let mut value = 0u64;
        for i in 0..bits {
            let at = self.pos + i;
            value |= u64::from((self.bytes[at / 8] >> (at % 8)) & 1) << i;
        }
        self.pos += bits;
        Ok(value as u32)
    }

    fn bytes_used(&self) -> usize {
        self.pos.div_ceil(8)
    }
}

/// The stats of one item stat list, by (stat, parameter).
type StatList = BTreeMap<(u32, u16), i32>;

fn set_stat(list: &mut StatList, id: u32, value: i32, param: u32) {
    if value == 0 {
        list.remove(&(id, param as u16));
    } else {
        list.insert((id, param as u16), value);
    }
}

fn list_value(list: &StatList, id: u32, param: u16) -> i32 {
    list.get(&(id, param)).copied().unwrap_or(0)
}

/// An item as loaded: the fields the version-96 item writer reads back.
#[derive(Debug, Default, Clone)]
struct LoadedItem {
    flags: u32,
    version: u32,
    mode: u32,
    body_loc: u32,
    x: u32,
    y: u32,
    page: u32,
    code: u32,
    seed: u32,
    level: u32,
    quality: u32,
    variant: u32,
    auto_magic: u16,
    prefix: [u16; 3],
    suffix: [u16; 3],
    rare_prefix: u32,
    rare_suffix: u32,
    file_index: i32,
    ear_level: u32,
    player_name: Vec<u8>,
    realm: Option<(u32, u32)>,
    armor_class: i32,
    max_durability: i32,
    durability: i32,
    gold: i32,
    quantity: i32,
    sockets: i32,
    quest_difficulty: i32,
    base: StatList,
    set_lists: [Option<StatList>; 5],
    runeword_list: Option<StatList>,
    sockets_filled: Vec<LoadedItem>,
}

/// The item fields of the first bits of a record that the list reader needs before the item loads.
struct RecordInfo {
    code: u32,
    used_sockets: u32,
}

fn renamed_code(code: u32, version: u32) -> u32 {
    if version <= 0x5c && code == u32::from_le_bytes(*b"nec ") { u32::from_le_bytes(*b"neg ") } else { code }
}

fn read_record_info(bytes: &[u8], version: u32) -> Result<Option<RecordInfo>, Overrun> {
    let mut r = BitReader::new(bytes);
    if r.read(16)? != 0x4d4a {
        return Ok(None);
    }
    let flags = r.read(32)?;
    r.read(10)?;
    let mode = r.read(3)?;
    if mode == MODE_GROUND || mode == MODE_DROPPED {
        r.read(32)?;
    } else {
        r.read(15)?;
    }
    let code = if flags & F_EAR != 0 { u32::from_le_bytes(*b"ear ") } else { renamed_code(r.read(32)?, version) };
    let used_sockets = if flags & (ITEM_CRUDE | F_COMPACT) == 0 { r.read(3)? } else { 0 };
    Ok(Some(RecordInfo { code, used_sockets }))
}

fn read_name(r: &mut BitReader<'_>) -> Result<Vec<u8>, Overrun> {
    let mut name = Vec::new();
    loop {
        let c = r.read(7)? as u8;
        if c == 0 {
            return Ok(name);
        }
        name.push(c);
    }
}

/// Item versions of a save by its version: the offsets taken off the stored prefix and automagic rows.
fn affix_deltas(version: u32) -> (i32, i32) {
    match version {
        0x48 | 0x49 | 0x50 | 0x51 | 0x52 => (0x295, 0x4ee),
        0x53 | 0x54 => (0x2a2, 0x4f1),
        0x55..=0x57 => (0x2a3, 0x4f2),
        0x58 => (0x2d9, 0x5a0),
        _ => (0, 0),
    }
}

struct ItemReader<'t> {
    tables: &'t OldSaveTables,
    items: &'t ItemSaveTables,
    version: u32,
}

/// The outcome of loading one record: the item (none when it failed to load) and the bytes it took.
struct Loaded {
    item: Option<LoadedItem>,
    consumed: usize,
}

impl ItemReader<'_> {
    fn is(&self, code: u32, kind: &str) -> bool {
        let code = String::from_utf8_lossy(&code.to_le_bytes()).trim_end().to_string();
        self.items.item_is(&code, kind)
    }

    fn layout(&self, code: u32) -> Option<codec::ItemSaveLayout> {
        let code = String::from_utf8_lossy(&code.to_le_bytes()).trim_end().to_string();
        self.items.item_layout(&code)
    }

    fn read_bits(&self, r: &mut BitReader<'_>, id: u32, index: usize) -> Result<i32, Overrun> {
        let row = self.tables.stat(id).copied().unwrap_or_default();
        Ok(r.read(u32::from(row.save_bits[index]))? as i32 - row.save_add[index])
    }

    fn read_width(&self, r: &mut BitReader<'_>, id: u32, index: usize, bits: u32) -> Result<i32, Overrun> {
        let row = self.tables.stat(id).copied().unwrap_or_default();
        Ok(r.read(bits)? as i32 - row.save_add[index])
    }

    fn load(&self, bytes: &[u8], code: u32) -> Result<Loaded, Overrun> {
        let mut r = BitReader::new(bytes);
        if r.read(16)? != 0x4d4a {
            return Ok(Loaded { item: None, consumed: 0 });
        }
        let mut flags = r.read(32)?;
        let crude = flags & ITEM_CRUDE != 0;
        flags &= !(ITEM_CRUDE | ITEM_SERVER);
        let mut item = LoadedItem { flags, code, quality: QUALITY_NORMAL, level: 1, ..LoadedItem::default() };
        let ok = if flags & F_COMPACT != 0 { self.read_compact(&mut r, &mut item)? } else { self.read_complete(&mut r, &mut item, crude)? };
        Ok(Loaded { item: ok.then_some(item), consumed: r.bytes_used() })
    }

    fn read_position(&self, r: &mut BitReader<'_>, item: &mut LoadedItem) -> Result<(), Overrun> {
        item.version = r.read(10)?;
        item.mode = r.read(3)?;
        if item.mode == MODE_GROUND || item.mode == MODE_DROPPED {
            item.x = r.read(16)?;
            item.y = r.read(16)?;
        } else {
            item.body_loc = r.read(4)?;
            item.x = r.read(4)?;
            item.y = r.read(4)?;
            item.page = r.read(3)?;
        }
        Ok(())
    }

    fn read_realm(&self, r: &mut BitReader<'_>, item: &mut LoadedItem) -> Result<(), Overrun> {
        if self.version > 0x56 && r.read(1)? != 0 {
            let first = r.read(32)?;
            let second = r.read(32)?;
            if self.version > 0x5d {
                r.read(32)?;
            }
            item.realm = Some((first, second));
        }
        Ok(())
    }

    fn read_compact(&self, r: &mut BitReader<'_>, item: &mut LoadedItem) -> Result<bool, Overrun> {
        self.read_position(r, item)?;
        if item.flags & F_EAR != 0 {
            item.file_index = r.read(3)? as i32;
            item.ear_level = r.read(7)?;
            item.player_name = read_name(r)?;
        } else {
            r.read(32)?;
            if self.is(item.code, "gold") {
                item.gold = if r.read(1)? != 0 { r.read(32)? as i32 } else { r.read(12)? as i32 };
            }
            let layout = self.layout(item.code);
            if self.version > 0x5c && layout.is_some_and(|l| l.quest && l.quest_diff_check) {
                let row = self.tables.stat(STAT_QUEST_DIFFICULTY).copied().unwrap_or_default();
                let raw = r.read(u32::from(row.save_bits[0]))? as i32 - row.save_add[0];
                item.quest_difficulty = raw << (row.valshift.max(0) as u32);
            }
        }
        self.read_realm(r, item)?;
        Ok(true)
    }

    fn read_complete(&self, r: &mut BitReader<'_>, item: &mut LoadedItem, crude: bool) -> Result<bool, Overrun> {
        let version = self.version;
        self.read_position(r, item)?;
        let stored_code = r.read(32)?;
        if crude {
            item.level = 1;
            item.quality = QUALITY_LOW;
            return Ok(true);
        }
        let mut error = false;
        // The socketed item count; the list reader took it from the record head already.
        r.read(3)?;
        item.seed = r.read(32)?;
        item.level = r.read(7)?;
        item.quality = r.read(4)?;
        if r.read(1)? != 0 {
            item.variant = r.read(3)?;
        }
        let (prefix_delta, automagic_delta) = affix_deltas(version);
        let prefix_offset = self.tables.prefix_offset - prefix_delta;
        let automagic_offset = self.tables.automagic_offset - automagic_delta;
        item.auto_magic = if r.read(1)? != 0 {
            let mut auto = r.read(11)? as u16;
            if version <= 0x58 {
                auto = 0;
            } else {
                if version <= 0x59 {
                    auto = auto.wrapping_add(1);
                }
                if auto > 0 {
                    auto = auto.wrapping_add(automagic_offset as u16);
                }
            }
            auto
        } else {
            0
        };
        let with_offset = |value: u16| if value > 0 { value.wrapping_add(prefix_offset as u16) } else { value };
        match item.quality {
            QUALITY_LOW | QUALITY_SUPERIOR => item.file_index = r.read(3)? as i32,
            QUALITY_NORMAL => {
                if self.is(item.code, "char") {
                    if r.read(1)? != 0 {
                        item.prefix[0] = with_offset(r.read(11)? as u16);
                    } else {
                        item.suffix[0] = r.read(11)? as u16;
                    }
                }
                if self.is(item.code, "body") && !self.is(item.code, "play") {
                    item.file_index = r.read(10)? as i32;
                }
                if self.is(item.code, "scro") || self.is(item.code, "book") {
                    item.suffix[0] = r.read(5)? as u16;
                }
            }
            QUALITY_RARE | QUALITY_CRAFTED => {
                item.rare_prefix = r.read(8)?;
                item.rare_suffix = r.read(8)?;
                for i in 0..3 {
                    item.prefix[i] = if r.read(1)? != 0 {
                        let mut prefix = r.read(11)? as u16;
                        if version <= 0x59 {
                            prefix = prefix.wrapping_add(1);
                        }
                        with_offset(prefix)
                    } else {
                        0
                    };
                    item.suffix[i] = if r.read(1)? != 0 {
                        let mut suffix = r.read(11)? as u16;
                        if version <= 0x59 {
                            suffix = suffix.wrapping_add(1);
                        }
                        suffix
                    } else {
                        0
                    };
                }
            }
            QUALITY_TEMPERED => {
                item.rare_prefix = r.read(8)?;
                item.rare_suffix = r.read(8)?;
            }
            QUALITY_MAGIC => {
                item.prefix[0] = with_offset(r.read(11)? as u16);
                item.suffix[0] = r.read(11)? as u16;
            }
            QUALITY_UNIQUE => {
                let index = r.read(12)? as usize;
                item.file_index = if index >= self.tables.unique_count { -1 } else { index as i32 };
            }
            QUALITY_SET => {
                let set = r.read(12)? as usize;
                if version <= 0x5c {
                    if set < self.tables.set_count {
                        let row = self
                            .tables
                            .set_items
                            .iter()
                            .enumerate()
                            .filter(|(_, (_, owner))| *owner == set as i32)
                            .take(6)
                            .find(|(_, (code, _))| *code == stored_code);
                        match row {
                            Some((index, _)) => item.file_index = index as i32,
                            None => error = true,
                        }
                    } else {
                        error = true;
                    }
                } else if set < self.tables.set_items.len() {
                    item.file_index = set as i32;
                } else {
                    error = true;
                }
            }
            _ => error = true,
        }
        let runeword = item.flags & F_RUNEWORD != 0;
        if runeword {
            item.prefix[0] = r.read(16)? as u16;
        }
        if item.flags & F_EAR != 0 {
            item.file_index = r.read(3)? as i32;
            item.ear_level = r.read(7)?;
            item.player_name = read_name(r)?;
        } else if item.flags & F_PERSONALIZED != 0 {
            item.player_name = read_name(r)?;
        }
        self.read_realm(r, item)?;
        let index = usize::from(version < 0x5d);
        if self.is(item.code, "armo") {
            item.armor_class = self.read_bits(r, STAT_ARMORCLASS, index)?;
            self.read_durability(r, item, index)?;
        } else if self.is(item.code, "weap") {
            self.read_durability(r, item, index)?;
        } else if self.is(item.code, "gold") {
            item.gold = if r.read(1)? != 0 { r.read(32)? as i32 } else { r.read(12)? as i32 };
        }
        if self.layout(item.code).is_some_and(|l| l.stackable) {
            item.quantity = r.read(if version <= 0x50 { 8 } else { 9 })? as i32;
        }
        if item.flags & F_SOCKETED != 0 {
            let bits = self.tables.stat(STAT_NUMSOCKETS).map_or(0, |row| u32::from(row.save_bits[index]));
            item.sockets = r.read(bits)? as i32;
        }
        let mut list_count = 0;
        let mut set_mask = 0;
        if version > 0x54 && item.quality == QUALITY_SET {
            list_count = 5;
            set_mask = r.read(5)?;
        }
        if runeword {
            list_count += 1;
        }
        for list in -1..list_count as i32 {
            let mut stats = StatList::new();
            let place = if list < 0 {
                0
            } else if runeword && list == list_count as i32 - 1 {
                6
            } else if set_mask & (1 << list) != 0 {
                1 + list as usize
            } else {
                continue;
            };
            if self.read_stat_list(r, &mut stats, index)? {
                error = true;
            }
            match place {
                0 => item.base = stats,
                6 => item.runeword_list = Some(stats),
                set => item.set_lists[set - 1] = Some(stats),
            }
        }
        Ok(!error)
    }

    fn read_durability(&self, r: &mut BitReader<'_>, item: &mut LoadedItem, index: usize) -> Result<(), Overrun> {
        item.max_durability = self.read_bits(r, STAT_MAXDURABILITY, index)?;
        if item.max_durability != 0 {
            let row = self.tables.stat(STAT_DURABILITY).copied().unwrap_or_default();
            let bits = if self.version <= 0x5f { 8 } else { u32::from(row.save_bits[index]) };
            item.durability = r.read(bits)? as i32 - row.save_add[index];
        }
        Ok(())
    }

    /// One stat list up to its terminator. Returns whether the list repeats strength.
    fn read_stat_list(
        &self,
        r: &mut BitReader<'_>,
        list: &mut StatList,
        index: usize,
    ) -> Result<bool, Overrun> {
        let version = self.version;
        let mut repeated_strength = false;
        let mut last = u32::MAX;
        let mut id = r.read(9)?;
        while id != STAT_END {
            if id == STAT_STRENGTH && last == STAT_STRENGTH {
                repeated_strength = true;
                break;
            }
            last = id;
            let Some(row) = self.tables.stat(id).copied() else { break };
            let narrow = |bits: u32, old: u32| if version <= 0x51 { old } else { bits };
            let bits_of = |id: u32| self.tables.stat(id).map_or(0, |row| u32::from(row.save_bits[index]));
            match id {
                STAT_STRENGTH | STAT_DEXTERITY => {
                    let value = self.read_bits(r, id, index)?;
                    set_stat(list, id, value, 0);
                }
                STAT_VITALITY | STAT_ENERGY => {
                    let value = self.read_bits(r, id, index)?;
                    set_stat(list, id, value, 0);
                    if version <= 0x55 {
                        if id == STAT_VITALITY {
                            let value = self.read_bits(r, STAT_MAXHP, index)?;
                            set_stat(list, STAT_MAXHP, value << 8, 0);
                        } else {
                            let value = self.read_bits(r, STAT_MAXMANA, index)?;
                            set_stat(list, STAT_MAXMANA, value, 0);
                        }
                    }
                }
                STAT_MAXDAMAGE_PERCENT => {
                    let value = self.read_bits(r, id, index)?;
                    set_stat(list, id, value, 0);
                    let value = self.read_bits(r, STAT_MINDAMAGE_PERCENT, index)?;
                    set_stat(list, STAT_MINDAMAGE_PERCENT, value, 0);
                }
                STAT_FIREMIN => {
                    let value = self.read_width(r, id, index, narrow(bits_of(id), 6))?;
                    set_stat(list, id, value, 0);
                    let value = self.read_width(r, STAT_FIREMAX, index, narrow(bits_of(STAT_FIREMAX), 7))?;
                    set_stat(list, STAT_FIREMAX, value, 0);
                }
                STAT_LIGHTMIN => {
                    let value = self.read_bits(r, id, index)?;
                    set_stat(list, id, value, 0);
                    let value = self.read_width(r, STAT_LIGHTMAX, index, narrow(bits_of(STAT_LIGHTMAX), 7))?;
                    set_stat(list, STAT_LIGHTMAX, value, 0);
                }
                STAT_MAGICMIN => {
                    let value = self.read_bits(r, id, index)?;
                    set_stat(list, id, value, 0);
                    let value = self.read_bits(r, STAT_MAGICMAX, index)?;
                    set_stat(list, STAT_MAGICMAX, value, 0);
                }
                STAT_COLDMIN => {
                    let value = self.read_bits(r, id, index)?;
                    set_stat(list, id, value, 0);
                    let value = self.read_width(r, STAT_COLDMAX, index, narrow(bits_of(STAT_COLDMAX), 7))?;
                    set_stat(list, STAT_COLDMAX, value, 0);
                    let value = self.read_bits(r, STAT_COLDLENGTH, index)?;
                    set_stat(list, STAT_COLDLENGTH, value, 0);
                }
                STAT_POISONMIN => {
                    let value = self.read_width(r, id, index, narrow(bits_of(id), 7))?;
                    set_stat(list, id, value, 0);
                    let value = self.read_width(r, STAT_POISONMAX, index, narrow(bits_of(STAT_POISONMAX), 8))?;
                    set_stat(list, STAT_POISONMAX, value, 0);
                    let value = self.read_bits(r, STAT_POISONLENGTH, index)?;
                    set_stat(list, STAT_POISONLENGTH, value, 0);
                    set_stat(list, STAT_POISON_COUNT, 1, 0);
                }
                STAT_FREEZE if version <= 0x59 => {
                    r.read(16)?;
                    set_stat(list, id, 1, 0);
                }
                83..=87 | 179 | 180 if version <= 0x5c => {
                    let param = match id {
                        83 => 0,
                        84 => 3,
                        85 => 2,
                        86 => 1,
                        87 => 4,
                        179 => 5,
                        _ => 6,
                    };
                    let value = r.read(3)? as i32;
                    set_stat(list, STAT_ADDCLASSSKILLS, value, param);
                }
                188..=193 if version <= 0x5c => {
                    let packed = r.read(10)?;
                    let class_tab = packed & 0x1f;
                    let (class, tab) = (class_tab / 3, class_tab % 3);
                    let level = ((packed >> 5) & 0x1f).min(7);
                    set_stat(list, STAT_ADDSKILL_TAB, level as i32, tab + class * 8);
                }
                STAT_ELEMSKILL if version <= 0x5c => {
                    let value = r.read(4)? as i32;
                    set_stat(list, STAT_ELEMSKILL, value, 1);
                }
                107..=109 | 181..=187 if version <= 0x5c => {
                    let packed = r.read(14)?;
                    let (skill, level) = (packed & 0x1ff, (packed >> 9) & 0x1f);
                    let max_level = self
                        .tables
                        .stat(STAT_SINGLESKILL)
                        .map_or(7, |row| (1i32 << row.save_bits[0]) - 1);
                    if level > 0
                        && level as i32 <= max_level
                        && self.tables.skill_desc_valid.get(skill as usize).copied().unwrap_or(false)
                    {
                        set_stat(list, STAT_SINGLESKILL, level as i32, skill);
                    }
                }
                195..=203 if version <= 0x5c => {
                    let packed = r.read(21)?;
                    let (skill, level, chance) = (packed & 0x1ff, (packed >> 9) & 0x1f, (packed >> 14) & 0x7f);
                    let stat = match id {
                        195..=197 => STAT_SKILLONATTACK,
                        198..=200 => STAT_SKILLONHIT,
                        _ => STAT_SKILLONGETHIT,
                    };
                    set_stat(list, stat, chance as i32, (level & 0x3f) + ((skill & 0xffff) << 6));
                }
                204..=213 if version <= 0x5c => {
                    let packed = r.read(if version <= 0x49 { 29 } else { 30 })?;
                    let (skill, level) = (packed & 0x1ff, (packed >> 9) & 0x1f);
                    let (charges, max) = ((packed >> 14) & 0xff, (packed >> 22) & 0xff);
                    let bits = self.tables.charged_level_bits;
                    let mask = (1u32 << bits) - 1;
                    set_stat(list, STAT_CHARGED, (charges + (max << 8)) as i32, (level & mask) + ((skill & 0xffff) << bits));
                }
                _ => self.read_single(r, list, &row, id, index)?,
            }
            id = r.read(9)?;
        }
        if version <= 0x5c {
            let all = list_value(list, STAT_ADDCLASSSKILLS, 0);
            if all > 0 && (1..=4).all(|param| list_value(list, STAT_ADDCLASSSKILLS, param) == all) {
                for class in 0..7 {
                    set_stat(list, STAT_ADDCLASSSKILLS, 0, class);
                }
                set_stat(list, STAT_ALLSKILLS, all, 0);
            }
        }
        Ok(repeated_strength)
    }

    fn read_single(
        &self,
        r: &mut BitReader<'_>,
        list: &mut StatList,
        row: &StatRow,
        id: u32,
        index: usize,
    ) -> Result<(), Overrun> {
        let version = self.version;
        let param_bits = row.param_bits[index];
        let mut bits = u32::from(row.save_bits[index]);
        let mut add = row.save_add[index];
        let mut stored = id;
        match id {
            23 if version <= 0x59 => bits = 5,
            24 if version <= 0x59 => bits = 6,
            74 if version <= 0x59 => (bits, add) = (5, 10),
            79 if version <= 0x59 => (bits, add) = (8, 0x14),
            80 if version <= 0x59 => (bits, add) = (7, 0x14),
            93 | 96 | 99 | 102 | 105 if version <= 0x57 => bits = 6,
            92 | 94 if version < 0x5d => stored = 93,
            95 | 97 if version < 0x5d => stored = 96,
            98 | 100 if version < 0x5d => stored = 99,
            101 | 103 if version < 0x5d => stored = 102,
            104 | 106 if version < 0x5d => stored = 105,
            _ => {}
        }
        let param = if param_bits > 0 { r.read(param_bits as u32)? & 0xffff } else { 0 };
        let raw = r.read(bits)?;
        let value = (raw as i32).wrapping_sub(add).wrapping_shl(row.valshift.max(0) as u32);
        set_stat(list, stored, value, param);
        Ok(())
    }
}

fn truncated(value: i32, bits: u32) -> u32 {
    match bits {
        0 => 0,
        32.. => value as u32,
        _ => (value as u32) & ((1u32 << bits) - 1),
    }
}

fn clamped(value: i32, bits: u32) -> u32 {
    match bits {
        0 => 0,
        32.. => value as u32,
        _ => (value.max(0) as u32).min((1u32 << bits) - 1),
    }
}

/// Writes loaded items in the version-96 item form.
struct ItemWriter<'t> {
    tables: &'t OldSaveTables,
    items: &'t ItemSaveTables,
}

impl ItemWriter<'_> {
    fn code_str(code: u32) -> String {
        String::from_utf8_lossy(&code.to_le_bytes()).trim_end().to_string()
    }

    fn is(&self, code: u32, kind: &str) -> bool {
        self.items.item_is(&Self::code_str(code), kind)
    }

    fn row(&self, id: u32) -> StatRow {
        self.tables.stat(id).copied().unwrap_or_default()
    }

    fn add(&self, id: u32) -> i32 {
        self.row(id).save_add[0]
    }

    fn bits(&self, id: u32) -> u32 {
        u32::from(self.row(id).save_bits[0])
    }

    /// A value the writer cuts to the field width, as the item model holds it.
    fn cut(&self, id: u32, value: i32) -> i64 {
        i64::from(truncated(value.wrapping_add(self.add(id)), self.bits(id))) - i64::from(self.add(id))
    }

    fn clamp(&self, id: u32, value: i32) -> i64 {
        i64::from(clamped(value.wrapping_add(self.add(id)), self.bits(id))) - i64::from(self.add(id))
    }

    fn item(&self, loaded: &LoadedItem) -> Item {
        let base = self.tables.base(loaded.code);
        let flags = (loaded.flags & !(ITEM_CRUDE | F_NEW | ITEM_SERVER))
            | F_JUSTSAVED
            | if base.compact_save { F_COMPACT } else { 0 };
        let ground = loaded.mode == MODE_GROUND || loaded.mode == MODE_DROPPED;
        let ear = (flags & F_EAR != 0).then(|| Ear {
            class: truncated(loaded.file_index, 3),
            level: truncated(loaded.ear_level as i32, 7),
            name: loaded.player_name.iter().map(|c| c & 0x7f).collect(),
        });
        let realm = loaded.realm.filter(|&(_, second)| second != 0).map(|(first, second)| [first, second, 0]);
        let gold = |value: i32| {
            let big = value >= 0x1000;
            (u32::from(big), clamped(value, if big { 32 } else { 12 }))
        };
        let mut item = Item {
            flags,
            format: loaded.version,
            mode: loaded.mode,
            ground: ground.then_some((loaded.x & 0xffff, loaded.y & 0xffff)),
            body_loc: loaded.body_loc,
            x: loaded.x,
            y: loaded.y,
            page: loaded.page,
            ear,
            code: if flags & F_EAR != 0 { *b"ear " } else { loaded.code.to_le_bytes() },
            gold: None,
            quest_diff: None,
            name: None,
            realm,
            ext: None,
            socketed: Vec::new(),
        };
        if flags & F_COMPACT != 0 {
            if flags & F_EAR == 0 {
                if self.is(loaded.code, "gold") {
                    item.gold = Some(gold(loaded.gold));
                }
                let layout = self.items.item_layout(&Self::code_str(loaded.code));
                if layout.is_some_and(|l| l.quest && l.quest_diff_check) {
                    let row = self.row(STAT_QUEST_DIFFICULTY);
                    let value = loaded.quest_difficulty >> row.valshift.max(0) as u32;
                    item.quest_diff = Some(self.clamp(STAT_QUEST_DIFFICULTY, value));
                }
            }
            return item;
        }
        if flags & F_EAR == 0 && flags & F_PERSONALIZED != 0 {
            item.name = Some(loaded.player_name.iter().map(|c| c & 0x7f).collect());
        }
        let prefix_offset = self.tables.prefix_offset;
        let prefix = |value: u16| {
            let value = if i32::from(value) > prefix_offset { value - prefix_offset as u16 } else { value };
            u32::from(value) & 0x7ff
        };
        let quality = match loaded.quality {
            QUALITY_LOW => Quality::Low(truncated(loaded.file_index, 3)),
            QUALITY_SUPERIOR => Quality::Superior(truncated(loaded.file_index, 3)),
            QUALITY_RARE | QUALITY_CRAFTED => {
                let mut affixes = [None; 6];
                for i in 0..3 {
                    let p = prefix(loaded.prefix[i]);
                    affixes[2 * i] = (p != 0).then_some(p);
                    let s = u32::from(loaded.suffix[i]) & 0x7ff;
                    affixes[2 * i + 1] = (loaded.suffix[i] != 0).then_some(s);
                }
                let (name1, name2) = (loaded.rare_prefix & 0xff, loaded.rare_suffix & 0xff);
                if loaded.quality == QUALITY_RARE {
                    Quality::Rare { name1, name2, affixes }
                } else {
                    Quality::Crafted { name1, name2, affixes }
                }
            }
            QUALITY_TEMPERED => {
                Quality::Tempered { name1: loaded.rare_prefix & 0xff, name2: loaded.rare_suffix & 0xff }
            }
            QUALITY_MAGIC => {
                Quality::Magic { prefix: prefix(loaded.prefix[0]), suffix: u32::from(loaded.suffix[0]) & 0x7ff }
            }
            QUALITY_SET | QUALITY_UNIQUE => {
                let index = if loaded.file_index < 0 { 0xfff } else { truncated(loaded.file_index, 12) };
                if loaded.quality == QUALITY_SET { Quality::Set(index) } else { Quality::Unique(index) }
            }
            _ => {
                let mut normal = NormalData::default();
                if self.is(loaded.code, "char") {
                    let p = prefix(loaded.prefix[0]);
                    normal.charm = Some(if p != 0 { (1, p) } else { (0, u32::from(loaded.suffix[0]) & 0x7ff) });
                }
                if self.is(loaded.code, "body") && !self.is(loaded.code, "play") {
                    normal.body_part = Some(truncated(loaded.file_index, 10));
                }
                if self.is(loaded.code, "scro") || self.is(loaded.code, "book") {
                    normal.scroll = Some(u32::from(loaded.suffix[0]) & 0x1f);
                }
                Quality::Normal(normal)
            }
        };
        let auto_magic = {
            let mut value = loaded.auto_magic;
            if i32::from(value) > self.tables.automagic_offset {
                value -= self.tables.automagic_offset as u16;
            }
            (value != 0).then_some(u32::from(value) & 0x7ff)
        };
        let armor = self.is(loaded.code, "armo");
        let weapon = !armor && self.is(loaded.code, "weap");
        let (mut defense, mut max_dur, mut cur_dur) = (None, None, None);
        if armor || weapon {
            if armor {
                defense = Some(self.cut(STAT_ARMORCLASS, loaded.armor_class));
            }
            max_dur = Some(self.cut(STAT_MAXDURABILITY, loaded.max_durability));
            if loaded.max_durability != 0 {
                cur_dur = Some(if armor {
                    self.cut(STAT_DURABILITY, loaded.durability)
                } else {
                    self.clamp(STAT_DURABILITY, loaded.durability)
                });
            }
        }
        let stackable = self.items.item_layout(&Self::code_str(loaded.code)).is_some_and(|l| l.stackable);
        let mut lists = vec![self.stat_list(&loaded.base)];
        let set_mask = (loaded.quality == QUALITY_SET).then(|| {
            let mut mask = 0;
            for (bit, list) in loaded.set_lists.iter().enumerate() {
                if let Some(list) = list {
                    mask |= 1 << bit;
                    lists.push(self.stat_list(list));
                }
            }
            mask
        });
        let runeword = (flags & F_RUNEWORD != 0).then(|| {
            lists.push(loaded.runeword_list.as_ref().map(|list| self.stat_list(list)).unwrap_or_default());
            u32::from(loaded.prefix[0])
        });
        item.ext = Some(Extended {
            n_socketed: loaded.sockets_filled.len() as u32 & 7,
            seed: loaded.seed,
            ilvl: loaded.level.min(99),
            quality,
            gfx: base.var_inv_gfx.then_some(loaded.variant & 7),
            auto_affix: auto_magic,
            runeword,
            defense,
            max_dur,
            cur_dur,
            gold: (!armor && !weapon && self.is(loaded.code, "gold")).then(|| gold(loaded.gold)),
            quantity: stackable.then_some(truncated(loaded.quantity, 9)),
            sockets: (flags & F_SOCKETED != 0).then(|| truncated(loaded.sockets, self.bits(STAT_NUMSOCKETS))),
            set_mask,
            lists,
        });
        item
    }

    /// The stats the writer stores of one list, in stored order.
    fn stat_list(&self, list: &StatList) -> Vec<Stat> {
        let mut seen: HashMap<u32, i32> = HashMap::new();
        let mut out = Vec::new();
        for (&(id, param), &value) in list {
            let row = self.row(id);
            if row.save_bits[0] == 0 {
                continue;
            }
            let value = value >> row.valshift.max(0) as u32;
            if value == 0 || value == seen.get(&id).copied().unwrap_or(0) {
                continue;
            }
            let follower = |id: u32, seen: &mut HashMap<u32, i32>, clamp: bool| {
                let base = list_value(list, id, 0);
                seen.insert(id, base);
                Stat { id, param: 0, value: if clamp { self.clamp(id, base) } else { self.cut(id, base) } }
            };
            match id {
                STAT_MAXDAMAGE_PERCENT | STAT_FIREMIN => {
                    out.push(Stat { id, param: 0, value: self.cut(id, value) });
                    out.push(follower(id + 1, &mut seen, false));
                }
                STAT_LIGHTMIN | STAT_MAGICMIN => {
                    out.push(Stat { id, param: 0, value: self.clamp(id, value) });
                    out.push(follower(id + 1, &mut seen, true));
                }
                STAT_COLDMIN | STAT_POISONMIN => {
                    out.push(Stat { id, param: 0, value: self.clamp(id, value) });
                    out.push(follower(id + 1, &mut seen, true));
                    out.push(follower(id + 2, &mut seen, true));
                }
                STAT_POISON_COUNT => {}
                _ => {
                    let param_bits = row.param_bits[0].max(0) as u32;
                    out.push(Stat { id, param: truncated(i32::from(param), param_bits), value: self.cut(id, value) });
                }
            }
        }
        out
    }
}

/// Item list rewriting over the save bytes.
struct Lists<'a, 't> {
    bytes: &'a [u8],
    pos: usize,
    reader: ItemReader<'t>,
    writer: ItemWriter<'t>,
}

impl Lists<'_, '_> {
    fn u16_at(&self, code: u32, what: &str) -> Result<u16, Refusal> {
        self.bytes
            .get(self.pos..self.pos + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| Refusal::new(code, format!("{what} ends early")))
    }

    fn marker(&mut self, marker: &[u8; 2], code: u32, what: &str) -> Result<(), Refusal> {
        if self.bytes.get(self.pos..self.pos + 2) != Some(marker.as_slice()) {
            return Err(Refusal::new(code, format!("{what} has no {:?} marker", String::from_utf8_lossy(marker))));
        }
        self.pos += 2;
        Ok(())
    }

    /// One record and its socketed records: the item (none when it or its parent failed to load).
    fn record(&mut self, code: u32, required: bool) -> Result<Option<LoadedItem>, Refusal> {
        let rest = &self.bytes[self.pos.min(self.bytes.len())..];
        let info = read_record_info(rest, self.reader.version)
            .map_err(|_| Refusal::new(code, "an item record ends early"))?
            .ok_or_else(|| Refusal::new(code, "an item record has no JM marker"))?;
        if self.reader.layout(info.code).is_none() {
            return Err(Refusal::new(
                code,
                format!("unknown item code {:?}", String::from_utf8_lossy(&info.code.to_le_bytes())),
            ));
        }
        let loaded = self
            .reader
            .load(rest, info.code)
            .map_err(|_| Refusal::new(code, "an item record ends early"))?;
        if loaded.consumed == 0 {
            return Err(Refusal::new(code, "an item record has no JM marker"));
        }
        self.pos += loaded.consumed;
        let mut item = loaded.item;
        if required && item.is_none() {
            return Err(Refusal::new(code, "failed to load the Iron Golem item or a socket filler"));
        }
        for _ in 0..info.used_sockets {
            let child = self.record(code, required)?;
            if let (Some(parent), Some(child)) = (item.as_mut(), child) {
                parent.sockets_filled.push(child);
            }
        }
        Ok(item)
    }

    /// One counted list, written again with the items that loaded.
    fn list(&mut self, code: u32, what: &str, out: &mut Vec<u8>) -> Result<(), Refusal> {
        self.marker(b"JM", code, what)?;
        let count = self.u16_at(code, what)?;
        self.pos += 2;
        let mut items = Vec::new();
        for _ in 0..count {
            if let Some(item) = self.record(code, false)? {
                items.push(item);
            }
        }
        out.extend_from_slice(b"JM");
        out.extend_from_slice(&(items.len() as u16).to_le_bytes());
        for loaded in &items {
            self.write(loaded, out, code)?;
        }
        Ok(())
    }

    fn write(&self, loaded: &LoadedItem, out: &mut Vec<u8>, code: u32) -> Result<(), Refusal> {
        let mut item = self.writer.item(loaded);
        item.socketed = loaded.sockets_filled.iter().map(|child| self.writer.item(child)).collect();
        codec::write_item(out, &item, self.writer.items)
            .map_err(|error| Refusal::new(code, format!("item {}: {error}", item.code_str())))
    }
}

/// The character stats of a version 0x5C to 0x5E save: "gf", a presence mask of the header's stat count and
/// one 32-bit value per present stat. Returns the stats and the offset after them.
fn read_masked_stats(bytes: &[u8], count: usize) -> Result<(Vec<(u32, i32)>, usize), Refusal> {
    let mask_bytes = count.div_ceil(8);
    let section = bytes.get(STATS_OFFSET..).unwrap_or_default();
    if section.len() < mask_bytes + 2 || &section[..2] != b"gf" {
        return Err(Refusal::new(refusal::STATS, "no gf stats section"));
    }
    let mask = &section[2..2 + mask_bytes];
    let mut at = 2 + mask_bytes;
    // The size check counts even the padding bits in the last mask byte. Only
    // declared stats consume values and move the start of the skill section.
    let words: usize = mask.iter().map(|byte| byte.count_ones() as usize).sum();
    if section.len() - at < 4 * words {
        return Err(Refusal::new(refusal::STATS, "stats section ends early"));
    }
    let mut stats = Vec::new();
    for id in 0..count {
        if mask[id / 8] & (1 << (id % 8)) != 0 {
            let value = i32::from_le_bytes(section[at..at + 4].try_into().unwrap());
            at += 4;
            stats.push((id as u32, value));
        }
    }
    Ok((stats, STATS_OFFSET + at))
}

fn character_stat(tables: &OldSaveTables, id: u32, value: i32) -> Option<CharStat> {
    let row = tables.stat(id)?;
    let bits = row.csv_bits.max(0) as u32;
    if bits == 0 || value == 0 || id >= STAT_END {
        return None;
    }
    let raw = if bits >= 32 {
        value as u32
    } else if row.csv_signed {
        let half = 1i64 << (bits - 1);
        (i64::from(value).clamp(-half, half - 1) as u32) & ((1u32 << bits) - 1)
    } else {
        clamped(value, bits)
    };
    Some(CharStat { id, param: 0, value: raw })
}

fn checked_header(bytes: &[u8]) -> Result<Vec<u8>, Refusal> {
    if !is_rewritten_version(bytes) {
        return Err(Refusal::new(refusal::HEADER, "not a save of version 0x5C to 0x5F"));
    }
    if bytes.len() < HEADER_LEN {
        return Err(Refusal::new(0x09, "save shorter than its header"));
    }
    if checksum(bytes) != u32::from_le_bytes(bytes[12..16].try_into().unwrap()) {
        return Err(Refusal::new(refusal::HEADER, "checksum mismatch"));
    }
    if usize::try_from(u32::from_le_bytes(bytes[8..12].try_into().unwrap())) != Ok(bytes.len()) {
        return Err(Refusal::new(refusal::HEADER, "size mismatch"));
    }
    if bytes[0x28] > 7 {
        return Err(Refusal::new(0x09, "invalid character class"));
    }
    if bytes[0x24] & 1 != 0 && bytes.len() != HEADER_LEN {
        return Err(Refusal::new(0x09, "new-character save has trailing data"));
    }
    let mut out = bytes[..HEADER_LEN].to_vec();
    out[4..8].copy_from_slice(&CURRENT_VERSION.to_le_bytes());
    out[0x23] = 0;
    out[0x29] = 0x10;
    out[0x2a] = SKILL_COUNT as u8;
    Ok(out)
}

/// Project a checked 0x5C through 0x5F envelope for the roster's version-96 parser.
/// The returned header has its own size and checksum. Only game admission reads the body.
pub fn legacy_roster_header(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut header = checked_header(bytes).ok()?;
    finish(&mut header);
    Some(header)
}

/// A version 0x5C to 0x5F save as a version-96 save.
pub(crate) fn rewrite(
    bytes: &[u8],
    tables: &OldSaveTables,
    items: &ItemSaveTables,
    hirelings: Option<&super::HirelingTables>,
) -> Result<Vec<u8>, Refusal> {
    let mut out = checked_header(bytes)?;
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let status = bytes[0x24];
    if status & 1 != 0 {
        finish(&mut out);
        return Ok(out);
    }
    read_quests(bytes).map_err(|error| Refusal::new(refusal::QUESTS, error))?;
    read_waypoints(bytes).map_err(|error| Refusal::new(refusal::WAYPOINTS, error))?;
    read_npc_introductions(bytes).map_err(|error| Refusal::new(refusal::INTRO, error))?;
    out.extend_from_slice(&bytes[HEADER_LEN..STATS_OFFSET]);

    let width = |id| tables.csv_width(id);
    let skills_at = if version <= 0x5e {
        let (stats, skills_at) = read_masked_stats(bytes, usize::from(bytes[0x29]))?;
        let stats: Vec<_> = stats.into_iter().filter_map(|(id, value)| character_stat(tables, id, value)).collect();
        out.extend(encode_stats(&stats, width).map_err(|error| Refusal::new(refusal::STATS, error))?);
        skills_at
    } else {
        let sections = CountedCharacterSections::parse(bytes, width).map_err(|error| match error {
            CharacterSectionError::Stats(reason) => Refusal::new(refusal::STATS, reason),
            CharacterSectionError::Skills(reason) => Refusal::new(refusal::SKILLS, reason),
        })?;
        let skills_at = sections.items_offset - 2 - sections.skill_ranks.len();
        // The long format already matches version 96. Preserve signed fields, layers and the
        // order of repeated writes, including a zero that clears an earlier value.
        out.extend_from_slice(&bytes[STATS_OFFSET..skills_at]);
        skills_at
    };

    let skill_count = usize::from(bytes[0x2a]);
    let ranks = bytes
        .get(skills_at..skills_at + 2 + skill_count)
        .filter(|section| section.starts_with(b"if"))
        .ok_or_else(|| Refusal::new(refusal::SKILLS, "no if skills section"))?;
    let mut saved = [0u8; SKILL_COUNT];
    for (slot, &rank) in saved.iter_mut().zip(&ranks[2..]) {
        *slot = rank;
    }
    out.extend_from_slice(b"if");
    out.extend_from_slice(&saved);

    let mut lists = Lists {
        bytes,
        pos: skills_at + 2 + skill_count,
        reader: ItemReader { tables, items, version },
        writer: ItemWriter { tables, items },
    };
    lists.list(refusal::ITEMS, "the player item list", &mut out)?;

    lists.marker(b"JM", refusal::CORPSE, "the corpse list")?;
    let corpses = lists.u16_at(refusal::CORPSE, "the corpse list")?;
    lists.pos += 2;
    if corpses >= 2 {
        return Err(Refusal::new(refusal::CORPSE, "more than one corpse"));
    }
    out.extend_from_slice(b"JM");
    out.extend_from_slice(&corpses.to_le_bytes());
    for _ in 0..corpses {
        let record = bytes
            .get(lists.pos..lists.pos + 12)
            .ok_or_else(|| Refusal::new(refusal::CORPSE, "corpse record ends early"))?;
        out.extend_from_slice(record);
        lists.pos += 12;
        lists.list(refusal::CORPSE, "the corpse item list", &mut out)?;
    }

    super::discard_unknown_hireling(&mut out, hirelings);
    if status & 0x20 != 0 && lists.pos + 2 <= bytes.len() {
        lists.marker(b"jf", refusal::HIRELING, "the hireling section")?;
        out.extend_from_slice(b"jf");
        if super::header_merc_present(&out) {
            lists.list(refusal::HIRELING, "the hireling item list", &mut out)?;
        }
    }
    if status & 0x20 != 0 && lists.pos + 2 <= bytes.len() {
        lists.marker(b"kf", refusal::HIRELING, "the golem section")?;
        out.extend_from_slice(b"kf");
        let golem = *bytes.get(lists.pos).ok_or_else(|| Refusal::new(refusal::HIRELING, "golem section ends early"))?;
        lists.pos += 1;
        match if golem == 0 { None } else { lists.record(refusal::HIRELING, true)? } {
            Some(item) => {
                out.push(1);
                lists.write(&item, &mut out, refusal::HIRELING)?;
            }
            None => out.push(0),
        }
    }
    finish(&mut out);
    Ok(out)
}

fn finish(out: &mut [u8]) {
    let len = out.len() as u32;
    out[8..12].copy_from_slice(&len.to_le_bytes());
    out[12..16].fill(0);
    let sum = checksum(out);
    out[12..16].copy_from_slice(&sum.to_le_bytes());
}
