//! Serialize a v96 character from [`PlayerSaveState`]. [`PlayerSaveState::from_loaded`] applies
//! load-time normalization so the writer can rebuild the header, quests, waypoints, introductions,
//! stats, skills and item sections from live state. Finish with the file length and checksum.

use std::io;

use d2_items::item_codec::{F_NEW, Item, ItemSaveData, MODE_EQUIP, MODE_STORED, Quality};
use d2_save::{
    item_save::{ItemListRecords, ItemRecordTree, ItemSaveTables, read_item_list_records, read_item_section_records},
    layout::item_lists::Params as ItemListParams,
    save_header::{HEADER_LEN, SaveHeader, checksum},
    save_sections::CountedCharacterSections,
};

use crate::item::skill_select::{Hand, Hands, OWN};
use super::{
    appearance::{AppearanceTable, ItemAppearanceData, appearance},
    saved_stats::SavedStatSchema,
};

const SAVE_MAGIC: u32 = 0xaa55_aa55;
const SAVE_VERSION: u32 = 0x60;
/// Use the installed skill count per class. The standard tables contain 30.
pub(super) const MAX_SKILLS_PER_CLASS: u8 = 30;
const QUEST_MAGIC: u32 = 0x216f_6f57; // "Woo!"
const QUEST_VERSION: u32 = 6;
const QUEST_SECTION_LEN: usize = 0x12a;
pub(super) const QUEST_RECORD_LEN: usize = 0x60;
const WAYPOINT_MAGIC: u16 = 0x5357; // "WS"
const WAYPOINT_SECTION_LEN: usize = 0x50;
const WAYPOINT_ENTRY_LEN: usize = 0x18;
pub(super) const WAYPOINT_RECORD_LEN: usize = 0x10;
const WAYPOINT_SIGNATURE: u16 = 0x102;
const NPC_MAGIC: u16 = 0x7701;
const NPC_SECTION_LEN: usize = 0x34;
pub(crate) const STAT_END: u32 = 0x1ff;
const ITEM_LIST_MAGIC: &[u8; 2] = b"JM";
/// Clear the server flag and set the saved flag on every disk record.
const ITEM_FLAG_SERVER_CLEARED: u32 = 0x0008_0000;
const ITEM_FLAG_JUSTSAVED: u32 = 0x0080_0000;
const ITEM_MODE_CURSOR: u32 = 4;
const BODY_HEAD: u32 = 1;
const BODY_TORSO: u32 = 3;
const BODY_RIGHT_ARM: u32 = 4;
const BODY_LEFT_ARM: u32 = 5;
/// Body slots 1..=10; 11 and 12 are the expansion weapon-swap slots.
const BODY_SLOTS: u32 = 10;
/// Stored inventory pages use one-based numbering.
const INVENTORY_PAGE: u32 = 1;
const MERC_DEAD: u32 = 0x1_0000;
const STATUS_NEW_CHARACTER: u16 = 0x01;
const STATUS_EXPANSION: u16 = 0x20;
const STATUS_LADDER: u16 = 0x40;

pub(super) const STAT_STAMINA: u32 = 10;
pub(super) const STAT_MAX_STAMINA: u32 = 11;
pub(super) const STAT_LEVEL: u32 = 12;
pub(super) const STAT_GOLD: u32 = 14;
pub(super) const STAT_GOLD_BANK: u32 = 15;
/// The stash limit is independent of character level.
pub(super) const STASH_GOLD_LIMIT: i32 = 2_500_000;

/// One live hotkey or hand binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SkillBinding {
    /// `-1` is unassigned. Legacy saves use 12-bit IDs, native selections use the full word.
    pub(super) skill: i32,
    pub(super) left: bool,
    /// 1-based carried-list index of the owner item, or `None`.
    pub(super) item: Option<u16>,
}

impl SkillBinding {
    pub(super) const UNASSIGNED: Self = Self {
        skill: -1,
        left: false,
        item: None,
    };

    /// The value `0xffff` means unassigned. Otherwise the low 12 bits select the skill and bit 15
    /// selects the hand. Item index zero means no owner.
    fn from_save(record: &[u8]) -> Self {
        let word = u16::from_le_bytes([record[0], record[1]]);
        Self::from_words(word, u16::from_le_bytes([record[2], record[3]]))
    }

    fn from_words(word: u16, item: u16) -> Self {
        if word == 0xffff {
            return Self::UNASSIGNED;
        }
        Self {
            skill: i32::from(word & 0x0fff),
            left: word >> 15 != 0,
            item: (item != 0).then_some(item),
        }
    }

    fn write_hand(self, row: &mut [u8], index: u16) {
        row[..2].copy_from_slice(&(self.skill as u16).to_le_bytes());
        row[2..4].copy_from_slice(&index.to_le_bytes());
    }
}

/// The two active hands followed by the two selections on the other weapon set.
/// Owners in this image are one-based carried indices, never runtime item IDs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SavedHands {
    pub(super) swapped: bool,
    pub(super) selections: [SkillBinding; 4],
}

impl SavedHands {
    /// Native selections have a dedicated row per hand and no hand bit in the skill ID.
    pub(super) fn from_selections(swapped: bool, words: [(u16, u16); 4]) -> Self {
        Self {
            swapped,
            selections: words.map(|(skill, item)| match skill {
                u16::MAX => SkillBinding::UNASSIGNED,
                _ => SkillBinding { skill: i32::from(skill), left: false, item: (item != 0).then_some(item) },
            }),
        }
    }

    pub(super) fn read(bytes: &[u8]) -> Self {
        Self {
            swapped: weapon_swapped(bytes),
            selections: std::array::from_fn(|i| SkillBinding::from_save(&bytes[0x78 + 4 * i..])),
        }
    }

    pub(super) fn resolve(self, guids: &[u32]) -> Hands {
        let [left_data, right_data, switch_left, switch_right] = self.selections.map(|binding| Hand {
            skill: binding.skill,
            owner: binding.item.and_then(|i| guids.get(usize::from(i) - 1)).copied().unwrap_or(OWN),
        });
        Hands { left_data, right_data, switch_left, switch_right, weapon_swapped: self.swapped, ..Hands::default() }
    }

    pub(super) fn capture(hands: &Hands, guids: &[u32]) -> Self {
        let selections = [hands.left, hands.right, hands.switch_left, hands.switch_right].map(|hand| SkillBinding {
            skill: hand.skill,
            left: false,
            item: guids.iter().position(|&guid| guid == hand.owner && guid != OWN).map(|i| (i + 1) as u16),
        });
        Self { swapped: hands.weapon_swapped, selections }
    }

    pub(super) fn write_to_draft(self, bytes: &mut [u8]) {
        bytes[0x10] = u8::from(self.swapped);
        for (row, binding) in bytes[0x78..0x88].chunks_exact_mut(4).zip(self.selections) {
            binding.write_hand(row, binding.item.unwrap_or(0));
        }
    }
}

/// One serialized item root followed by its socketed descendants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ItemImage {
    /// Root record followed by its socketed records.
    pub(super) bytes: Vec<u8>,
    /// Offset of every record (root first) inside `bytes`.
    pub(super) records: Vec<usize>,
    pub(super) mode: u32,
    pub(super) body_loc: u32,
    /// Eligible primary weapons exclude missile potions.
    pub(super) primary_candidate: bool,
    /// Headgear other than circlets, torso armor and arm items contribute to appearance.
    pub(super) shapes_appearance: bool,
    /// The root's space-padded item code.
    pub(super) code: [u8; 4],
    /// Item and first-socket fields used to select graphics and colors.
    pub(super) appearance_data: ItemAppearanceData,
    /// Raw `maxstamina` of the root's own and runeword stat lists (before ValShift), when
    /// the item is active on its owner: worn in a body slot or a charm in the inventory.
    pub(super) max_stamina: i64,
}

impl ItemImage {
    fn is_cursor(&self) -> bool {
        self.mode == ITEM_MODE_CURSOR
    }

    fn arm(&self) -> Option<u32> {
        (self.mode == MODE_EQUIP && matches!(self.body_loc, BODY_RIGHT_ARM | BODY_LEFT_ARM))
            .then_some(self.body_loc)
    }

    /// Apply disk flags to every record. Loading clears NEW, so only items created this session
    /// retain it.
    fn write(&self, out: &mut Vec<u8>, items_created: bool) {
        let start = out.len();
        out.extend_from_slice(&self.bytes);
        let cleared = ITEM_FLAG_SERVER_CLEARED | if items_created { 0 } else { F_NEW };
        for &record in &self.records {
            let flags = start + record + 2..start + record + 6;
            let value = u32::from_le_bytes(out[flags.clone()].try_into().unwrap());
            let value = (value & !cleared) | ITEM_FLAG_JUSTSAVED;
            out[flags].copy_from_slice(&value.to_le_bytes());
        }
    }
}

/// An owner's inventory: the carried list in insertion order and the hand (cursor) item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InventoryImage {
    pub(super) carried: Vec<ItemImage>,
    pub(super) cursor: Option<ItemImage>,
}

impl InventoryImage {
    /// Count root items, including an occupied cursor.
    fn count(&self) -> u16 {
        (self.carried.len() + usize::from(self.cursor.is_some())) as u16
    }

    /// The first equipped arm weapon in carried order becomes primary.
    pub(super) fn primary_arm(&self) -> Option<u32> {
        self.carried
            .iter()
            .find(|item| item.arm().is_some() && item.primary_candidate)
            .and_then(ItemImage::arm)
    }

    /// Write JM and the count, then carried items other than the current arms. Write arms primary
    /// first (right first without a primary) and the cursor item last.
    fn write(&self, out: &mut Vec<u8>, items_created: bool) {
        out.extend_from_slice(ITEM_LIST_MAGIC);
        out.extend_from_slice(&self.count().to_le_bytes());
        for item in self.carried.iter().filter(|item| item.arm().is_none()) {
            item.write(out, items_created);
        }
        let arm = |location| self.carried.iter().find(|item| item.arm() == Some(location));
        let (right, left) = (arm(BODY_RIGHT_ARM), arm(BODY_LEFT_ARM));
        let order = if self.primary_arm() == Some(BODY_LEFT_ARM) {
            [left, right]
        } else {
            [right, left]
        };
        for item in order.into_iter().flatten() {
            item.write(out, items_created);
        }
        if let Some(cursor) = &self.cursor {
            cursor.write(out, items_created);
        }
    }

    /// Return a one-based carried index, or zero when no live item owns the binding.
    fn save_index(&self, item: Option<u16>) -> u16 {
        item.filter(|&index| usize::from(index) <= self.carried.len())
            .unwrap_or(0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CorpseImage {
    /// Preserve the opaque first word of the loaded corpse record.
    pub(super) unknown: u32,
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) items: InventoryImage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MercHeader {
    pub(super) seed: u32,
    pub(super) name_index: u16,
    pub(super) hireling_id: u16,
    pub(super) experience: u32,
    pub(super) dead: bool,
}

/// Live expansion pets at the same save point. Both inventories use the normal item list
/// encoding in memory. Only the golem's first root and its sockets go on disk.
#[derive(Clone, Debug, Default)]
pub(super) struct SessionPets {
    pub(super) merc: Option<(MercHeader, Vec<u8>)>,
    pub(super) golem: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MercState {
    pub(super) header: MercHeader,
    pub(super) items: InventoryImage,
}

/// Character, client and game state used to build the save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlayerSaveState {
    /// Preserve the client's spelling of the name (1 to 15 bytes).
    pub(super) name: Vec<u8>,
    /// The 16-bit client file flags include status and progression.
    pub(super) file_flags: u16,
    pub(super) class_id: u8,
    pub(super) create_time: u32,
    pub(super) weapon_swapped: bool,
    pub(super) hotkeys: [SkillBinding; 16],
    pub(super) left: Option<SkillBinding>,
    pub(super) right: SkillBinding,
    pub(super) left_swap: SkillBinding,
    pub(super) right_swap: SkillBinding,
    pub(super) act: u8,
    pub(super) appearance: [u8; 32],
    pub(super) guild_rank: u8,
    pub(super) quests: [[u8; QUEST_RECORD_LEN]; 3],
    pub(super) waypoints: [[u8; WAYPOINT_RECORD_LEN]; 3],
    pub(super) npc_intro: [[u8; 8]; 3],
    pub(super) npc_intro2: [[u8; 8]; 3],
    /// Base stats keyed by `(stat << 16) | param`.
    pub(super) stats: Vec<(u32, u16, i32)>,
    pub(super) skills: Vec<u8>,
    pub(super) items: InventoryImage,
    pub(super) corpse: Option<CorpseImage>,
    pub(super) merc: Option<MercState>,
    pub(super) golem: Option<ItemImage>,
}

/// Game settings for the character save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GameSaveFacts {
    /// Transient player states affect the appearance header only.
    pub(super) active_states: crate::monster::states::StateMask,
    pub(super) expansion: bool,
    /// Set the ladder flag only for ladder games.
    pub(super) ladder: bool,
    pub(super) difficulty: u8,
    /// Low word of the initial seed. Keep the saved word when no game seed is available.
    pub(super) init_seed: Option<u32>,
    /// A character created this session keeps NEW on items that have never been reloaded.
    pub(super) new_character: bool,
}

pub(super) struct SaveFileTables<'a> {
    pub(super) stats: &'a SavedStatSchema,
    pub(super) skill_cap: u8,
    pub(super) items: &'a ItemSaveTables,
    pub(super) derived: Option<&'a DerivedSaveTables>,
}

/// Installed facts beyond the save layout: the appearance type table and the
/// `maxstamina` ValShift for item bonuses.
pub(super) struct DerivedSaveTables {
    pub(super) appearance: AppearanceTable,
    pub(super) max_stamina_shift: u32,
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

pub(super) fn weapon_swapped(bytes: &[u8]) -> bool {
    bytes[0x10] & 1 != 0
}

/// The image of one root record and its socketed records.
fn item_image(root: &ItemRecordTree, bytes: &[u8], tables: &ItemSaveTables) -> ItemImage {
    let span = root.span();
    let records = root.records();
    ItemImage {
        bytes: bytes[span.clone()].to_vec(),
        records: records.iter().map(|record| record.bytes.start - span.start).collect(),
        ..item_metadata(&root.item, records.get(1).map(|record| record.item.code), tables)
    }
}

/// Appearance and equipment properties also apply to items without a v96 disk image.
pub(super) fn item_metadata(item: &Item, first_socket: Option<[u8; 4]>, tables: &ItemSaveTables) -> ItemImage {
    let code = item.code_str();
    ItemImage {
        bytes: Vec::new(),
        records: Vec::new(),
        mode: item.mode,
        body_loc: item.body_loc,
        primary_candidate: tables.item_is(&code, "weap") && !tables.item_is(&code, "tpot"),
        shapes_appearance: item.mode == MODE_EQUIP
            && match item.body_loc {
                BODY_HEAD => !tables.item_is(&code, "circ"),
                BODY_TORSO | BODY_RIGHT_ARM | BODY_LEFT_ARM => true,
                _ => false,
            },
        code: item.code,
        appearance_data: item_appearance_data(item, first_socket),
        max_stamina: item_max_stamina(item, tables),
    }
}

/// The inventory of one item list: the hand (cursor) item apart, the other roots carried in
/// list order.
fn inventory_image(
    list: &ItemListRecords,
    bytes: &[u8],
    tables: &ItemSaveTables,
) -> io::Result<InventoryImage> {
    let mut inventory = InventoryImage::default();
    for root in &list.roots {
        let image = item_image(root, bytes, tables);
        if image.is_cursor() {
            // The loader places the hand item outside the carried list.
            if inventory.cursor.replace(image).is_some() {
                return Err(invalid("multiple saved cursor items"));
            }
        } else {
            inventory.carried.push(image);
        }
    }
    Ok(inventory)
}

/// Extract item and first-socket fields for equipment graphics and palette selection.
fn item_appearance_data(root: &Item, first_socket: Option<[u8; 4]>) -> ItemAppearanceData {
    let Some(ext) = root.ext.as_ref() else {
        return ItemAppearanceData {
            flags: root.flags,
            first_socket,
            ..ItemAppearanceData::default()
        };
    };
    let (magic_prefixes, magic_suffixes, file_index) = match &ext.quality {
        Quality::Magic { prefix, suffix } => ([*prefix as u16, 0, 0], [*suffix as u16, 0, 0], None),
        Quality::Rare { affixes, .. } => (
            [
                affixes[0].unwrap_or(0) as u16,
                affixes[2].unwrap_or(0) as u16,
                affixes[4].unwrap_or(0) as u16,
            ],
            [
                affixes[1].unwrap_or(0) as u16,
                affixes[3].unwrap_or(0) as u16,
                affixes[5].unwrap_or(0) as u16,
            ],
            None,
        ),
        Quality::Unique(id) | Quality::Set(id) => ([0; 3], [0; 3], Some(*id as u16)),
        _ => ([0; 3], [0; 3], None),
    };
    ItemAppearanceData {
        flags: root.flags,
        ilvl: ext.ilvl.max(1),
        quality: ext.quality.number(),
        magic_prefixes,
        magic_suffixes,
        auto_magic: ext.auto_affix.unwrap_or(0) as u16,
        file_index,
        first_socket,
    }
}

/// Raw `maxstamina` an item adds to its owner while active: a worn body-slot root or an
/// inventory charm, from the root's own list and its runeword list.
fn item_max_stamina(root: &Item, tables: &ItemSaveTables) -> i64 {
    let active = match root.mode {
        MODE_EQUIP => (1..=BODY_SLOTS).contains(&root.body_loc),
        MODE_STORED => root.page == INVENTORY_PAGE && tables.item_is(&root.code_str(), "char"),
        _ => false,
    };
    let Some(ext) = root.ext.as_ref().filter(|_| active) else {
        return 0;
    };
    let own = ext.lists.first().into_iter();
    let runeword = ext.runeword.and_then(|_| ext.lists.last()).into_iter();
    own.chain(runeword)
        .flatten()
        .filter(|stat| stat.id == STAT_MAX_STAMINA)
        .map(|stat| stat.value)
        .sum()
}

/// One item list image (`JM`, count, roots with socketed records).
pub(super) fn inventory_from_list(
    bytes: &[u8],
    tables: &ItemSaveTables,
) -> io::Result<InventoryImage> {
    let list = read_item_list_records(bytes, 0, tables).map_err(invalid)?;
    if list.bytes.end != bytes.len() {
        return Err(invalid("trailing bytes after the item list"));
    }
    inventory_image(&list, bytes, tables)
}

/// The owner inventories of a save's item sections.
struct LoadedItems {
    items: InventoryImage,
    corpse: Option<CorpseImage>,
    merc_items: Option<InventoryImage>,
    golem: Option<ItemImage>,
}

impl LoadedItems {
    /// Read the item sections from the player list at `pos`.
    fn read(
        bytes: &[u8],
        pos: usize,
        params: &ItemListParams,
        tables: &ItemSaveTables,
    ) -> io::Result<Self> {
        let records = read_item_section_records(bytes, pos, params, tables).map_err(invalid)?;
        if records.corpses.len() > 1 {
            return Err(invalid(format!(
                "{} corpses; a save holds at most one",
                records.corpses.len()
            )));
        }
        let corpse = match records.corpses.first() {
            Some(corpse) => Some(CorpseImage {
                unknown: corpse.unknown,
                x: corpse.x,
                y: corpse.y,
                items: inventory_image(&corpse.items, bytes, tables)?,
            }),
            None => None,
        };
        let merc_items = match &records.mercenary {
            Some(list) => Some(inventory_image(list, bytes, tables)?),
            None => None,
        };
        // The golem record is kept as a carried item; a record in the hand (cursor) mode is
        // not kept.
        let golem = records
            .golem
            .as_ref()
            .map(|root| item_image(root, bytes, tables))
            .filter(|image| !image.is_cursor());
        Ok(Self {
            items: inventory_image(&records.player, bytes, tables)?,
            corpse,
            merc_items,
            golem,
        })
    }
}

impl PlayerSaveState {
    /// Reconstruct live state from a v96 save. Normalize the act, file flags, guild rank, quest
    /// flags and waypoints. Keep the last value for each stat key, removing zeroes. Restore
    /// skills, place items in file order and load any hireling before applying gold limits and
    /// restoring stamina.
    #[cfg(test)]
    pub(super) fn from_loaded(
        bytes: &[u8],
        tables: &SaveFileTables<'_>,
        game: &GameSaveFacts,
    ) -> io::Result<Self> {
        Self::from_image(bytes, tables, game, GoldFixup::Clamp)
    }

    fn from_image(
        bytes: &[u8],
        tables: &SaveFileTables<'_>,
        game: &GameSaveFacts,
        gold: GoldFixup,
    ) -> io::Result<Self> {
        let header = SaveHeader::parse(bytes).map_err(invalid)?;
        let file_flags = u16_at(bytes, 0x24);
        if file_flags & STATUS_NEW_CHARACTER != 0 {
            return Err(invalid("a new-character header has no saved body"));
        }
        let hotkeys = std::array::from_fn(|slot| {
            let record = 0x38 + slot * 4;
            SkillBinding::from_save(&bytes[record..record + 4])
        });
        let SavedHands { swapped, selections: [left, right, left_swap, right_swap] } = SavedHands::read(bytes);
        let act_byte = bytes[0xa8 + usize::from(game.difficulty)] & 0x7f;
        let act = if act_byte >= 5 { 0 } else { act_byte };

        let quest_start = HEADER_LEN;
        if u32_at(bytes, quest_start) != QUEST_MAGIC || u32_at(bytes, quest_start + 4) != QUEST_VERSION
        {
            return Err(invalid("invalid quest section"));
        }
        let quests = std::array::from_fn(|difficulty| {
            let start = quest_start + 10 + difficulty * QUEST_RECORD_LEN;
            let mut record: [u8; QUEST_RECORD_LEN] =
                bytes[start..start + QUEST_RECORD_LEN].try_into().unwrap();
            reset_quest_flags(&mut record);
            record
        });

        let waypoint_start = quest_start + QUEST_SECTION_LEN;
        if u16_at(bytes, waypoint_start) != WAYPOINT_MAGIC {
            return Err(invalid("invalid waypoint section"));
        }
        let mut waypoints = [[0; WAYPOINT_RECORD_LEN]; 3];
        for (difficulty, record) in waypoints.iter_mut().enumerate() {
            let start = waypoint_start + 8 + difficulty * WAYPOINT_ENTRY_LEN;
            *record = load_waypoint(&bytes[start..start + WAYPOINT_RECORD_LEN])?;
        }

        let npc_start = waypoint_start + WAYPOINT_SECTION_LEN;
        if u16_at(bytes, npc_start) != NPC_MAGIC {
            return Err(invalid("invalid NPC introduction section"));
        }
        let npc_intro = std::array::from_fn(|act| {
            let start = npc_start + 4 + act * 8;
            bytes[start..start + 8].try_into().unwrap()
        });
        let npc_intro2 = std::array::from_fn(|act| {
            let start = npc_start + 0x1c + act * 8;
            bytes[start..start + 8].try_into().unwrap()
        });

        let sections = CountedCharacterSections::parse(bytes, |id| tables.stats.widths(id))
            .map_err(invalid)?;
        let mut state_stats = Vec::new();
        for stat in &sections.stats {
            let (value_bits, param_bits, signed) = tables
                .stats
                .csv_encoding(stat.id)
                .ok_or_else(|| invalid(format!("unknown character stat {}", stat.id)))?;
            let param = if param_bits == 0 {
                0
            } else {
                sign_extend(stat.param, param_bits) as u16
            };
            let value = if signed && value_bits < 32 {
                sign_extend(stat.value, value_bits)
            } else {
                stat.value as i32
            };
            set_stat(&mut state_stats, stat.id, param, value);
        }
        let mut skills = vec![0; usize::from(MAX_SKILLS_PER_CLASS)];
        for (rank, saved) in skills.iter_mut().zip(sections.skill_ranks) {
            *rank = *saved;
        }

        let merc_header = header.hireling.map(|hireling| MercHeader {
            seed: hireling.seed,
            name_index: hireling.name_index,
            hireling_id: hireling.hireling_id,
            experience: hireling.experience,
            dead: hireling.dead,
        });
        let params = ItemListParams {
            mercenary: merc_header.is_some(),
            expansion: game.expansion,
        };
        let LoadedItems { items, corpse, merc_items, golem } =
            LoadedItems::read(bytes, sections.items_offset, &params, tables.items)?;
        // Ignore trailing bytes after the corpse list in Classic or the golem section in expansion
        // saves.
        let merc = merc_header.map(|header| MercState {
            header,
            items: merc_items.unwrap_or_default(),
        });

        let mut state = Self {
            name: header.name.to_vec(),
            file_flags,
            class_id: header.class_id,
            create_time: u32_at(bytes, 0x2c),
            weapon_swapped: swapped,
            hotkeys,
            left: Some(left),
            right,
            left_swap,
            right_swap,
            act,
            appearance: bytes[0x88..0xa8].try_into().unwrap(),
            guild_rank: bytes[0xcf],
            quests,
            waypoints,
            npc_intro,
            npc_intro2,
            stats: state_stats,
            skills,
            items,
            corpse,
            merc,
            golem,
        };
        state.apply_load_fixups(gold, tables);
        Ok(state)
    }

    /// Restore stamina to the base maximum plus active item bonuses (see
    /// [`ItemImage::max_stamina`]). This calculation omits set bonuses, socketed items, percentage
    /// and per-level stats, vitality effects, breakage and unmet requirements.
    fn apply_load_fixups(&mut self, gold_fixup: GoldFixup, tables: &SaveFileTables<'_>) {
        if gold_fixup == GoldFixup::Clamp {
            let level = self.stat(STAT_LEVEL);
            let gold = self.stat(STAT_GOLD);
            if gold < 0 || i64::from(gold) > i64::from(level) * 10_000 {
                set_stat(&mut self.stats, STAT_GOLD, 0, 0);
            }
            let bank = self.stat(STAT_GOLD_BANK);
            if !(0..=STASH_GOLD_LIMIT).contains(&bank) {
                set_stat(&mut self.stats, STAT_GOLD_BANK, 0, 0);
            }
        }
        let mut max_stamina = i64::from(self.stat(STAT_MAX_STAMINA));
        if let Some(derived) = tables.derived {
            let bonus: i64 = self.items.carried.iter().map(|item| item.max_stamina).sum();
            max_stamina += bonus << derived.max_stamina_shift;
        }
        let max_stamina = max_stamina.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        set_stat(&mut self.stats, STAT_STAMINA, 0, max_stamina);
    }

    pub(super) fn stat(&self, id: u32) -> i32 {
        self.stats
            .iter()
            .find(|&&(stat, param, _)| stat == id && param == 0)
            .map_or(0, |&(_, _, value)| value)
    }

    pub(super) fn set_stat(&mut self, id: u32, param: u16, value: i32) {
        set_stat(&mut self.stats, id, param, value);
    }

    /// Serialize a character without a trade backup.
    pub(super) fn write(
        &self,
        tables: &SaveFileTables<'_>,
        game: &GameSaveFacts,
        loaded_init_seed: u32,
        time32: i32,
    ) -> io::Result<Vec<u8>> {
        let mut out = self.header(game, tables, loaded_init_seed, time32)?;
        self.write_quests(&mut out);
        self.write_waypoints(&mut out);
        self.write_npc(&mut out);
        self.write_stats(&mut out, tables)?;
        out.extend_from_slice(b"if");
        // Base levels use the Experience cap even when no points changed after admission.
        out.extend(self.skills.iter().map(|&rank| rank.min(tables.skill_cap)));
        self.items.write(&mut out, game.new_character);
        self.write_corpse(&mut out, game.new_character);
        if game.expansion {
            out.extend_from_slice(b"jf");
            if let Some(merc) = &self.merc {
                merc.items.write(&mut out, game.new_character);
            }
            out.extend_from_slice(b"kf");
            match &self.golem {
                Some(item) => {
                    out.push(1);
                    item.write(&mut out, game.new_character);
                }
                None => out.push(0),
            }
        }
        let size = u32::try_from(out.len()).map_err(|_| invalid("save exceeds 4 GiB"))?;
        out[8..12].copy_from_slice(&size.to_le_bytes());
        let sum = checksum(&out);
        out[12..16].copy_from_slice(&sum.to_le_bytes());
        Ok(out)
    }

    fn header(
        &self,
        game: &GameSaveFacts,
        tables: &SaveFileTables<'_>,
        loaded_init_seed: u32,
        time32: i32,
    ) -> io::Result<Vec<u8>> {
        if !(1..16).contains(&self.name.len()) || self.name.contains(&0) {
            return Err(invalid("the client name must have 1 to 15 bytes"));
        }
        let mut h = vec![0; HEADER_LEN];
        h[0..4].copy_from_slice(&SAVE_MAGIC.to_le_bytes());
        h[4..8].copy_from_slice(&SAVE_VERSION.to_le_bytes());
        h[0x10] = u8::from(self.weapon_swapped);
        h[0x14..0x14 + self.name.len()].copy_from_slice(&self.name);
        let mut status = self.file_flags;
        if game.expansion {
            status |= STATUS_EXPANSION;
        }
        if game.ladder {
            status |= STATUS_LADDER;
        }
        h[0x24..0x28].copy_from_slice(&u32::from(status).to_le_bytes());
        h[0x28] = self.class_id;
        h[0x29] = 0x10;
        h[0x2a] = MAX_SKILLS_PER_CLASS;
        h[0x2b] = self.stat(STAT_LEVEL) as u8;
        h[0x2c..0x30].copy_from_slice(&self.create_time.to_le_bytes());
        h[0x30..0x34].copy_from_slice(&time32.to_le_bytes());
        h[0x34..0x38].copy_from_slice(&(-1_i32).to_le_bytes());
        for (slot, binding) in self.hotkeys.iter().enumerate() {
            let record = 0x38 + slot * 4;
            if !(-1..0x8000).contains(&binding.skill) {
                return Err(invalid("hotkey skill exceeds 15 bits"));
            }
            let word = if binding.left { 0x8000 } else { 0 } | binding.skill as u16;
            h[record..record + 2].copy_from_slice(&word.to_le_bytes());
            let index = self.items.save_index(binding.item);
            h[record + 2..record + 4].copy_from_slice(&index.to_le_bytes());
        }
        let mut hand = |offset: usize, binding: &SkillBinding| {
            binding.write_hand(&mut h[offset..offset + 4], self.items.save_index(binding.item));
        };
        if let Some(left) = &self.left {
            hand(0x78, left);
        }
        hand(0x7c, &self.right);
        hand(0x80, &self.left_swap);
        hand(0x84, &self.right_swap);
        // Initialize both arrays to 0xff and rebuild them from worn equipment when tables are
        // available. This prevents unequipped items from leaving stale graphics.
        if let Some(derived) = tables.derived {
            let arrays = appearance(&self.items, self.class_id, &derived.appearance, &game.active_states);
            h[0x88..0xa8].copy_from_slice(&arrays);
        } else if self.items.carried.iter().any(|item| item.shapes_appearance) {
            h[0x88..0xa8].copy_from_slice(&self.appearance);
        } else {
            h[0x88..0xa8].fill(0xff);
        }
        h[0xa8 + usize::from(game.difficulty)] = self.act | 0x80;
        let seed = game.init_seed.unwrap_or(loaded_init_seed);
        h[0xab..0xaf].copy_from_slice(&seed.to_le_bytes());
        if let Some(merc) = &self.merc {
            let flags = if merc.header.dead { MERC_DEAD } else { 0 };
            h[0xaf..0xb3].copy_from_slice(&flags.to_le_bytes());
            h[0xb3..0xb7].copy_from_slice(&merc.header.seed.to_le_bytes());
            h[0xb7..0xb9].copy_from_slice(&merc.header.name_index.to_le_bytes());
            h[0xb9..0xbb].copy_from_slice(&merc.header.hireling_id.to_le_bytes());
            h[0xbb..0xbf].copy_from_slice(&merc.header.experience.to_le_bytes());
        }
        h[0xcf] = self.guild_rank;
        Ok(h)
    }

    fn write_quests(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&QUEST_MAGIC.to_le_bytes());
        out.extend_from_slice(&QUEST_VERSION.to_le_bytes());
        out.extend_from_slice(&(QUEST_SECTION_LEN as u16).to_le_bytes());
        for record in &self.quests {
            out.extend_from_slice(record);
        }
    }

    fn write_waypoints(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&WAYPOINT_MAGIC.to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&(WAYPOINT_SECTION_LEN as u16).to_le_bytes());
        for record in &self.waypoints {
            // Restore the default waypoint signature for 0 and 0x101.
            out.extend_from_slice(&WAYPOINT_SIGNATURE.to_le_bytes());
            out.extend_from_slice(&record[2..]);
            out.extend_from_slice(&[0; WAYPOINT_ENTRY_LEN - WAYPOINT_RECORD_LEN]);
        }
    }

    fn write_npc(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&NPC_MAGIC.to_le_bytes());
        out.extend_from_slice(&(NPC_SECTION_LEN as u16).to_le_bytes());
        for record in &self.npc_intro {
            out.extend_from_slice(record);
        }
        for record in &self.npc_intro2 {
            out.extend_from_slice(record);
        }
    }

    /// Write base stats with nonzero CSvBits in key order. Clamp to the field width using
    /// CSvSigned, then terminate the list with 0x1ff.
    fn write_stats(&self, out: &mut Vec<u8>, tables: &SaveFileTables<'_>) -> io::Result<()> {
        out.extend_from_slice(b"gf");
        let mut writer = BitStream::default();
        for &(id, param, value) in &self.stats {
            let Some((bits, param_bits, signed)) = tables.stats.csv_encoding(id) else {
                continue;
            };
            if bits == 0 {
                continue;
            }
            let clamped = clamp_stat(value, bits, signed);
            writer.write(id, 9);
            if param_bits != 0 {
                writer.write(u32::from(param), param_bits);
            }
            writer.write(clamped, bits);
        }
        writer.write(STAT_END, 9);
        out.extend_from_slice(&writer.bytes);
        Ok(())
    }

    /// Write a single corpse only when it holds items.
    fn write_corpse(&self, out: &mut Vec<u8>, items_created: bool) {
        out.extend_from_slice(ITEM_LIST_MAGIC);
        match self
            .corpse
            .as_ref()
            .filter(|corpse| corpse.items.count() != 0)
        {
            Some(corpse) => {
                out.extend_from_slice(&1_u16.to_le_bytes());
                out.extend_from_slice(&corpse.unknown.to_le_bytes());
                out.extend_from_slice(&corpse.x.to_le_bytes());
                out.extend_from_slice(&corpse.y.to_le_bytes());
                corpse.items.write(out, items_created);
            }
            None => out.extend_from_slice(&0_u16.to_le_bytes()),
        }
    }
}

/// Load, normalize and rewrite a v96 save.
#[cfg(test)]
pub(super) fn rewrite_save(
    bytes: &[u8],
    tables: &SaveFileTables<'_>,
    game: &GameSaveFacts,
    time32: i32,
) -> io::Result<Vec<u8>> {
    let state = PlayerSaveState::from_loaded(bytes, tables, game)?;
    state.write(tables, game, u32_at(bytes, 0xab), time32)
}

/// Both NPC introduction banks for one difficulty in [`write_session_save`]. Session saves keep
/// live carried and stashed gold without repeating load-time limits. Stamina still resets to
/// maximum on admission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NpcIntroBanks {
    pub(crate) difficulty: u8,
    /// Little-endian flags for NPCs the player has spoken to.
    pub(crate) spoken: u64,
    /// Little-endian secondary introduction flags.
    pub(crate) intro2: u64,
}

pub(super) fn write_session_save(
    bytes: &[u8],
    tables: &SaveFileTables<'_>,
    game: &GameSaveFacts,
    time32: i32,
    stats: &[(u32, i32)],
    carried: Option<(&[u8], i32)>,
    quests: Option<(u8, &[u16; 48])>,
    intro: Option<NpcIntroBanks>,
    pets: Option<&SessionPets>,
    waypoints: Option<(u8, &[u16; 8])>,
    skills: Option<&[u8]>,
    act: Option<u8>,
    corpse: Option<Option<(u32, u32, &[u8])>>,
) -> io::Result<Vec<u8>> {
    let mut state = PlayerSaveState::from_image(bytes, tables, game, GoldFixup::Keep)?;
    // The header stores `act | 0x80` in the current difficulty's act slot.
    if let Some(act) = act.filter(|&act| act < 5) {
        state.act = act;
    }
    // Keep the loaded pets only until the live world supplies a snapshot.
    if let Some(pets) = pets {
        state.merc = match &pets.merc {
            Some((header, list)) => Some(MercState { header: *header, items: inventory_from_list(list, tables.items)? }),
            None => None,
        };
        state.golem = match &pets.golem {
            Some(list) => inventory_from_list(list, tables.items)?.carried.into_iter().next(),
            None => None,
        };
    }
    // Replace both introduction banks for the active difficulty.
    if let Some(banks) = intro
        && let (Some(primary), Some(secondary)) = (
            state.npc_intro.get_mut(usize::from(banks.difficulty)),
            state.npc_intro2.get_mut(usize::from(banks.difficulty)),
        )
    {
        *primary = banks.spoken.to_le_bytes();
        *secondary = banks.intro2.to_le_bytes();
    }
    // Copy each difficulty's quest bits unchanged from the live player.
    if let Some(bank) = quests.and_then(|(difficulty, record)| {
        state.quests.get_mut(usize::from(difficulty)).map(|bank| (bank, record))
    }) {
        let (bank, record) = bank;
        for (bytes, word) in bank.chunks_exact_mut(2).zip(record) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
    }
    // Replace waypoints for the active difficulty.
    if let Some((difficulty, words)) = waypoints
        && let Some(record) = state.waypoints.get_mut(usize::from(difficulty))
    {
        for (bytes, word) in record.chunks_exact_mut(2).zip(words) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        record[0..2].copy_from_slice(&WAYPOINT_SIGNATURE.to_le_bytes());
    }
    for &(id, value) in stats {
        state.set_stat(id, 0, value);
    }
    if let Some(skills) = skills {
        state.skills = skills.to_vec();
    }
    // A live player item list replaces the loaded one ([`write_with_carried`]).
    if let Some((list, gold)) = carried {
        state.items = inventory_from_list(list, tables.items)?;
        set_stat(&mut state.stats, STAT_GOLD, 0, gold);
    }
    // Save the live corpse position and items with a zero first word, or an empty list if there is
    // no body.
    if let Some(corpse) = corpse {
        state.corpse = match corpse {
            Some((x, y, list)) => Some(CorpseImage { unknown: 0, x, y, items: inventory_from_list(list, tables.items)? }),
            None => None,
        };
    }
    state.write(tables, game, u32_at(bytes, 0xab), time32)
}

/// Rewrite the loaded character with live gold and the `carried` item list (JM, root count and
/// records).
#[cfg(test)]
pub(super) fn write_with_carried(
    bytes: &[u8],
    tables: &SaveFileTables<'_>,
    game: &GameSaveFacts,
    carried: &[u8],
    gold: i32,
    time32: i32,
) -> io::Result<Vec<u8>> {
    let mut state = PlayerSaveState::from_image(bytes, tables, game, GoldFixup::Keep)?;
    state.items = inventory_from_list(carried, tables.items)?;
    set_stat(&mut state.stats, STAT_GOLD, 0, gold);
    state.write(tables, game, u32_at(bytes, 0xab), time32)
}

/// [`write_with_carried`] with each `(stat, value)` of `stats` set (parameter 0) instead of
/// the gold alone; the header level follows `STAT_LEVEL`.
#[cfg(test)]
pub(super) fn write_with_carried_and_stats(
    bytes: &[u8],
    tables: &SaveFileTables<'_>,
    game: &GameSaveFacts,
    carried: &[u8],
    stats: &[(u32, i32)],
) -> io::Result<Vec<u8>> {
    let mut state = PlayerSaveState::from_image(bytes, tables, game, GoldFixup::Keep)?;
    state.items = inventory_from_list(carried, tables.items)?;
    for &(id, value) in stats {
        set_stat(&mut state.stats, id, 0, value);
    }
    state.write(tables, game, u32_at(bytes, 0xab), 0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GoldFixup {
    Clamp,
    Keep,
}

/// Reset bits 13 and 14 in the first 42 quest words. Set bit 15 when bit 1 is present.
pub(super) fn reset_quest_flags(record: &mut [u8; QUEST_RECORD_LEN]) {
    for quest in 0..0x2a {
        let word = u16::from_le_bytes([record[quest * 2], record[quest * 2 + 1]]);
        let mut next = word & !((1 << 13) | (1 << 14));
        if word & (1 << 1) != 0 {
            next |= 1 << 15;
        }
        record[quest * 2..quest * 2 + 2].copy_from_slice(&next.to_le_bytes());
    }
}

/// Signatures 0 and 0x101 clear the record. Always enable the first waypoint.
fn load_waypoint(entry: &[u8]) -> io::Result<[u8; WAYPOINT_RECORD_LEN]> {
    let mut record: [u8; WAYPOINT_RECORD_LEN] = entry.try_into().unwrap();
    match u16_at(&record, 0) {
        WAYPOINT_SIGNATURE => {}
        0 | 0x101 => record = [0; WAYPOINT_RECORD_LEN],
        _ => return Err(invalid("invalid waypoint record signature")),
    }
    record[2] |= 1;
    Ok(record)
}

/// Keep stat keys sorted, replace existing values and remove keys on zero.
fn set_stat(stats: &mut Vec<(u32, u16, i32)>, id: u32, param: u16, value: i32) {
    let key = (id << 16) | u32::from(param);
    match stats.binary_search_by_key(&key, |&(stat, param, _)| (stat << 16) | u32::from(param)) {
        Ok(index) if value == 0 => {
            stats.remove(index);
        }
        Ok(index) => stats[index].2 = value,
        Err(_) if value == 0 => {}
        Err(index) => stats.insert(index, (id, param, value)),
    }
}

fn sign_extend(raw: u32, bits: u32) -> i32 {
    let shift = u32::BITS - bits;
    ((raw << shift) as i32) >> shift
}

/// Clamp values for save fields narrower than 32 bits.
fn clamp_stat(value: i32, bits: u32, signed: bool) -> u32 {
    if bits >= 32 {
        return value as u32;
    }
    if signed {
        let min = -1_i32 << (bits - 1);
        let max = (1_i32 << (bits - 1)) - 1;
        value.clamp(min, max) as u32
    } else {
        let max = ((1_u64 << bits) - 1) as i64;
        i64::from(value).clamp(0, max) as u32
    }
}

/// Write the least significant bit first.
#[derive(Default)]
struct BitStream {
    bytes: Vec<u8>,
    bit: usize,
}

impl BitStream {
    fn write(&mut self, value: u32, bits: u32) {
        for index in 0..bits {
            if self.bit % 8 == 0 {
                self.bytes.push(0);
            }
            if (value >> index) & 1 != 0 {
                *self.bytes.last_mut().unwrap() |= 1 << (self.bit % 8);
            }
            self.bit += 1;
        }
    }
}

/// Base class attributes at charstats.bin record offsets 0x30..0x36.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CharStatsBase {
    pub(super) strength: u8,
    pub(super) dexterity: u8,
    pub(super) energy: u8,
    pub(super) vitality: u8,
    pub(super) stamina: u8,
    pub(super) hp_add: u8,
}

impl CharStatsBase {
    pub(super) fn from_record(record: &[u8]) -> Option<Self> {
        let fields = record.get(0x30..0x36)?;
        Some(Self {
            strength: fields[0],
            dexterity: fields[1],
            energy: fields[2],
            vitality: fields[3],
            stamina: fields[4],
            hp_add: fields[5],
        })
    }

    /// Build the sorted base stats for a new Act I character. Omit zero hit and block values. The
    /// tables allocate no save bits for next experience, attack rate, velocity or animation rate.
    /// Later-act level scaling is unsupported.
    pub(super) fn act_one_stats(self) -> Vec<(u32, u16, i32)> {
        let life = (i32::from(self.hp_add) + i32::from(self.vitality)) << 8;
        let mana = i32::from(self.energy) << 8;
        let stamina = i32::from(self.stamina) << 8;
        let mut stats = Vec::new();
        for (id, value) in [
            (0, i32::from(self.strength)),
            (1, i32::from(self.energy)),
            (2, i32::from(self.dexterity)),
            (3, i32::from(self.vitality)),
            (6, life),
            (7, life),
            (8, mana),
            (9, mana),
            (STAT_STAMINA, stamina),
            (STAT_MAX_STAMINA, stamina),
            (STAT_LEVEL, 1),
        ] {
            set_stat(&mut stats, id, 0, value);
        }
        stats
    }
}

#[cfg(test)]
#[path = "save_file/tests.rs"]
mod tests;
