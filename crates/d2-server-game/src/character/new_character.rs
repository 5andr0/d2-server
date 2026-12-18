//! Create a player from a fresh header. Clear the new-file bit, start at act index zero with
//! creation time zero and enable the first waypoint under signature 0x102. Initialize class stats
//! and starter equipment. Both hands start with Attack before the class `StartSkill` overrides the
//! right hand.
//!
//! Draining equipment commands clears IGNORE and RELOAD. Starters retain SERVER, NEW, IDENTIFIED
//! and BEGINNER. Carried items skip room updates, so NEW persists until reload. Saving clears
//! SERVER, sets SAVED and marks compact bases COMPACT.

use std::{collections::HashMap, io};

use d2_items::{item_codec::{ Extended, F_COMPACT, F_IDENTIFIED, F_JUSTSAVED, F_NEW, F_STARTER, Item, ItemSaveData, MODE_BELT, MODE_EQUIP, MODE_STORED, NormalData, Q_NORMAL, Quality, Stat, write_item, }};
use d2_save::{item_save::{ItemSaveTables, type_is}, save_header::{HEADER_LEN, SaveHeader}};
use d2_tables::table::Table;
use crate::{data_source::DataSource, item::inventory_grid::Layout, player_classes::PlayerClasses};

use super::{
    save_file::{
        CharStatsBase, PlayerSaveState, QUEST_RECORD_LEN, SkillBinding, WAYPOINT_RECORD_LEN,
        inventory_from_list,
    },
    v96_storage::BackpackGrids,
};
use crate::seed::streams::{GameRng, UnitType};

const CHARSTATS_RECORD: usize = 0xc4;
const CHARSTATS_ITEMS: usize = 0x5c;
const CHARSTATS_ITEM_LEN: usize = 8;
const CHARSTATS_ITEM_COUNT: usize = 10;
const CHARSTATS_START_SKILL: usize = 0xac;
/// Classic characters cannot receive bases with version 100 or higher.
const EXPANSION_ITEM_VERSION: i64 = 100;
const ITEM_FORMAT_EXPANSION: u32 = 0x65;
const ITEM_FORMAT_CLASSIC: u32 = 2;
/// Starter items begin at item level 1.
const STARTER_ITEM_LEVEL: u32 = 1;
/// Clear this status bit when opening a fresh header.
const STATUS_NEW_CHARACTER: u16 = 0x01;
const STATUS_EXPANSION: u16 = 0x20;
/// Belt placement scans four columns.
const BELT_COLUMNS: usize = 4;
/// Starter flags after serialization, including NEW, IDENTIFIED and BEGINNER.
const STARTER_SAVED_FLAGS: u32 = F_IDENTIFIED | F_NEW | F_STARTER | F_JUSTSAVED;

/// One starter item entry in charstats.bin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StarterEntry {
    code: [u8; 4],
    body_loc: u8,
    count: u8,
    quality: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClassStarter {
    base: CharStatsBase,
    items: [StarterEntry; CHARSTATS_ITEM_COUNT],
    start_skill: i16,
}

/// The installed item fields that creation and placement read.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemFacts {
    primary_type: String,
    version: i64,
    stackable: bool,
    min_stack: i32,
    max_stack: i32,
    spawn_stack: i32,
    durability: u32,
    min_ac: i32,
    max_ac: i32,
    compact: bool,
    width: u8,
    height: u8,
    autobelt: bool,
    var_inv_gfx: i64,
    auto_prefix: bool,
    two_handed: bool,
    one_or_two_handed: bool,
}

/// Item type restrictions on body slots and dual wielding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TypeBody {
    /// `BodyLoc1` and `BodyLoc2` as bodylocs.txt row numbers.
    locations: (u8, u8),
    shoots: String,
    quiver: bool,
}

/// Installed tables for stock character creation.
pub(super) struct StarterTables {
    classes: Vec<ClassStarter>,
    items: HashMap<[u8; 4], ItemFacts>,
    /// `Beltable` and `Quiver` of each item type code.
    type_flags: HashMap<String, (bool, bool)>,
    type_bodies: HashMap<String, TypeBody>,
    equivalents: HashMap<String, Vec<String>>,
    grids: BackpackGrids,
    /// `numboxes` of the belts.txt `default` row (no belt worn).
    default_belt_boxes: usize,
    skill_count: i32,
    single_skill_stat: u32,
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn unsupported(detail: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, detail.into())
}

fn padded_code(cell: &str) -> Option<[u8; 4]> {
    let cell = cell.trim();
    if cell.is_empty() || cell.len() > 4 {
        return None;
    }
    let mut code = *b"    ";
    code[..cell.len()].copy_from_slice(cell.as_bytes());
    Some(code)
}

fn cell_i32(table: &Table, row: &[String], column: &str) -> i32 {
    table.int(row, column).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

impl StarterTables {
    pub(super) fn read(
        archives: &mut DataSource,
        item_types: &Table,
        weapons: &Table,
        armor: &Table,
        misc: &Table,
        single_skill_stat: Option<u32>,
    ) -> Result<Self, String> {
        let charstats = archives
            .read_gameplay(r"data\global\excel\charstats.bin")
            .map_err(|error| error.to_string())?
            .ok_or("charstats.bin is missing")?;
        let (_, records) = crate::preset_resources::table_records(
            &charstats.bytes,
            "charstats.bin",
            CHARSTATS_RECORD,
        )
        .map_err(|error| error.to_string())?;
        let class_count = PlayerClasses::for_source(archives).count();
        let classes = records
            .chunks_exact(CHARSTATS_RECORD)
            .take(class_count)
            .map(ClassStarter::from_record)
            .collect::<Option<Vec<_>>>()
            .ok_or("invalid charstats.bin class record")?;
        if classes.len() != class_count {
            return Err(if archives.is_native_d2r() {
                "charstats.bin has fewer than eight classes".into()
            } else {
                "charstats.bin has fewer than seven classes".into()
            });
        }

        let skills = archives
            .read_gameplay(r"data\global\excel\skills.bin")
            .map_err(|error| error.to_string())?
            .ok_or("skills.bin is missing")?;
        let skill_count = skills
            .bytes
            .first_chunk::<4>()
            .map(|count| i32::from_le_bytes(*count))
            .ok_or("skills.bin has no record count")?;

        let belts = archives
            .read(r"data\global\excel\belts.txt")
            .map_err(|error| error.to_string())?
            .ok_or("belts.txt is missing")?;
        let belts = Table::parse("belts.txt", &belts.bytes);
        let default_belt_boxes = belts
            .records()
            .into_iter()
            .find(|row| belts.get(row, "name") == "default")
            .and_then(|row| usize::try_from(belts.int(row, "numboxes")).ok())
            .filter(|&boxes| boxes != 0 && boxes % BELT_COLUMNS == 0)
            .ok_or("belts.txt has no usable default row")?;

        let body_locations = archives
            .read(r"data\global\excel\bodylocs.txt")
            .map_err(|error| error.to_string())?
            .ok_or("bodylocs.txt is missing")?;
        let body_locations = Table::parse("bodylocs.txt", &body_locations.bytes);
        let body_location_codes: Vec<String> = body_locations
            .records()
            .into_iter()
            .map(|row| body_locations.get(row, "Code").to_owned())
            .collect();
        let body_location = |code: &str| {
            if code.is_empty() {
                return 0;
            }
            body_location_codes
                .iter()
                .position(|known| known == code)
                .and_then(|index| u8::try_from(index).ok())
                .unwrap_or(0)
        };
        let mut type_flags = HashMap::new();
        let mut type_bodies = HashMap::new();
        let mut equivalents = HashMap::new();
        for row in item_types.records() {
            let code = item_types.get(row, "Code");
            if code.is_empty() || type_flags.contains_key(code) {
                continue;
            }
            type_flags.insert(
                code.to_owned(),
                (
                    item_types.int(row, "Beltable") != 0,
                    item_types.int(row, "Quiver") != 0,
                ),
            );
            type_bodies.insert(
                code.to_owned(),
                TypeBody {
                    locations: (
                        body_location(item_types.get(row, "BodyLoc1")),
                        body_location(item_types.get(row, "BodyLoc2")),
                    ),
                    shoots: item_types.get(row, "Shoots").to_owned(),
                    quiver: item_types.int(row, "Quiver") != 0,
                },
            );
            equivalents.insert(
                code.to_owned(),
                ["Equiv1", "Equiv2"]
                    .into_iter()
                    .map(|column| item_types.get(row, column).to_owned())
                    .filter(|equivalent| !equivalent.is_empty())
                    .collect(),
            );
        }

        let mut items = HashMap::new();
        for table in [weapons, armor, misc] {
            for row in table.records() {
                let Some(code) = padded_code(table.get(row, "code")) else {
                    continue;
                };
                items.entry(code).or_insert_with(|| ItemFacts {
                    primary_type: table.get(row, "type").to_owned(),
                    version: table.int(row, "version"),
                    stackable: table.int(row, "stackable") != 0,
                    min_stack: cell_i32(table, row, "minstack"),
                    max_stack: cell_i32(table, row, "maxstack"),
                    spawn_stack: cell_i32(table, row, "spawnstack"),
                    durability: table.int(row, "durability").clamp(0, 0xff) as u32,
                    min_ac: cell_i32(table, row, "minac"),
                    max_ac: cell_i32(table, row, "maxac"),
                    compact: table.int(row, "compactsave") != 0,
                    width: table.int(row, "invwidth").clamp(0, 0xff) as u8,
                    height: table.int(row, "invheight").clamp(0, 0xff) as u8,
                    autobelt: table.int(row, "autobelt") != 0,
                    var_inv_gfx: table.int(row, "varinvgfx"),
                    auto_prefix: table.int(row, "auto prefix") != 0,
                    two_handed: table.int(row, "2handed") != 0,
                    one_or_two_handed: table.int(row, "1or2handed") != 0,
                });
            }
        }

        Ok(Self {
            classes,
            items,
            type_flags,
            type_bodies,
            equivalents,
            grids: BackpackGrids::read(archives).map_err(|error| error.to_string())?,
            default_belt_boxes,
            skill_count,
            single_skill_stat: single_skill_stat.ok_or("itemstatcost.txt has no item_singleskill")?,
        })
    }

    fn is_a(&self, kind: &str, target: &str) -> bool {
        type_is(kind, target, |code| {
            self.equivalents.get(code).map(Vec::as_slice)
        })
    }
}

impl ClassStarter {
    fn from_record(record: &[u8]) -> Option<Self> {
        let base = CharStatsBase::from_record(record)?;
        let items = std::array::from_fn(|index| {
            let offset = CHARSTATS_ITEMS + index * CHARSTATS_ITEM_LEN;
            StarterEntry {
                code: record[offset..offset + 4].try_into().unwrap(),
                body_loc: record[offset + 4],
                count: record[offset + 5],
                quality: record[offset + 6],
            }
        });
        let skill = record.get(CHARSTATS_START_SKILL..CHARSTATS_START_SKILL + 2)?;
        Some(Self {
            base,
            items,
            start_skill: i16::from_le_bytes([skill[0], skill[1]]),
        })
    }
}

/// Where a created starter came to rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    Equip(u8),
    Belt(u8),
    Inventory { x: u8, y: u8 },
}

/// Containers in starter placement order.
struct StarterInventory {
    grid_width: usize,
    grid_height: usize,
    cells: Vec<bool>,
    belt: Vec<Option<String>>,
    /// The code equipped at each body location.
    body: [Option<[u8; 4]>; 16],
}

impl StarterInventory {
    fn new(grid: [u8; 2], belt_boxes: usize) -> Self {
        let (grid_width, grid_height) = (usize::from(grid[0]), usize::from(grid[1]));
        Self {
            grid_width,
            grid_height,
            cells: vec![false; grid_width * grid_height],
            belt: vec![None; belt_boxes],
            body: [None; 16],
        }
    }

    fn occupied(&self, x: isize, y: isize) -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < self.grid_width
            && (y as usize) < self.grid_height
            && self.cells[y as usize * self.grid_width + x as usize]
    }

    /// Scan columns and rows from the far edge. Score each free rectangle by occupied neighbors
    /// and grid edges touched. Return immediately on a perfect fit. Otherwise keep the first
    /// highest positive score.
    fn place_in_grid(&mut self, width: u8, height: u8) -> Option<(u8, u8)> {
        let (w, h) = (usize::from(width), usize::from(height));
        if w == 0 || h == 0 || w > self.grid_width || h > self.grid_height {
            return None;
        }
        let full = 2 * (w + h);
        let mut best = 0;
        let mut chosen = None;
        'scan: for col in (0..self.grid_width).rev() {
            for row in (0..self.grid_height).rev() {
                if col + w > self.grid_width || row + h > self.grid_height {
                    continue;
                }
                let free = (row..row + h)
                    .all(|y| (col..col + w).all(|x| !self.cells[y * self.grid_width + x]));
                if !free {
                    continue;
                }
                let (c, r) = (col as isize, row as isize);
                let mut score = 0;
                if col == 0 {
                    score += h;
                } else {
                    score += (r..r + h as isize).filter(|&y| self.occupied(c - 1, y)).count();
                }
                if col + w == self.grid_width {
                    score += h;
                } else {
                    score += (r..r + h as isize)
                        .filter(|&y| self.occupied(c + w as isize, y))
                        .count();
                }
                if row == 0 {
                    score += w;
                } else {
                    score += (c..c + w as isize).filter(|&x| self.occupied(x, r - 1)).count();
                }
                if row + h == self.grid_height {
                    score += w;
                } else {
                    score += (c..c + w as isize)
                        .filter(|&x| self.occupied(x, r + h as isize))
                        .count();
                }
                if score >= full {
                    chosen = Some((col, row));
                    break 'scan;
                }
                if score > best {
                    best = score;
                    chosen = Some((col, row));
                }
            }
        }
        let (col, row) = chosen?;
        for y in row..row + h {
            for x in col..col + w {
                self.cells[y * self.grid_width + x] = true;
            }
        }
        Some((col as u8, row as u8))
    }

    /// Prefer a free row in a column holding the same type. With `autobelt`, fall back to the
    /// first free slot.
    fn place_in_belt(&mut self, kind: &str, autobelt: bool) -> Option<u8> {
        let rows = self.belt.len() / BELT_COLUMNS;
        for column in 0..BELT_COLUMNS {
            let holds_kind = (0..rows)
                .any(|row| self.belt[row * BELT_COLUMNS + column].as_deref() == Some(kind));
            if !holds_kind {
                continue;
            }
            if let Some(row) = (0..rows).find(|row| self.belt[row * BELT_COLUMNS + column].is_none())
            {
                let slot = row * BELT_COLUMNS + column;
                self.belt[slot] = Some(kind.to_owned());
                return Some(slot as u8);
            }
        }
        if !autobelt {
            return None;
        }
        let slot = self.belt.iter().position(Option::is_none)?;
        self.belt[slot] = Some(kind.to_owned());
        Some(slot as u8)
    }
}

/// Inputs of one stock creation.
pub(super) struct NewCharacter<'a> {
    pub(super) fresh: &'a [u8],
    pub(super) tables: &'a StarterTables,
    pub(super) items: &'a ItemSaveTables,
}

/// Build the first save after player creation and linking have advanced `rng`. Draw each starter's
/// unit and modifier seeds from that same stream.
pub(super) fn create(input: NewCharacter<'_>, rng: &mut GameRng) -> io::Result<PlayerSaveState> {
    let NewCharacter {
        fresh,
        tables,
        items: item_tables,
    } = input;
    if fresh.len() != HEADER_LEN {
        return Err(invalid("a new character is a header-only save"));
    }
    let header = SaveHeader::parse(fresh).map_err(invalid)?;
    let status = u16::from_le_bytes([fresh[0x24], fresh[0x25]]);
    if status & STATUS_NEW_CHARACTER == 0 {
        return Err(invalid("the save is not a new character"));
    }
    let expansion = status & STATUS_EXPANSION != 0;
    let mut list = Vec::new();
    let mut count = 0_u16;
    let (base, start_skill) = roll_starters(
        tables,
        item_tables,
        header.class_id,
        StarterMode::V96 { expansion },
        rng,
        |item| {
            write_item(&mut list, &item, item_tables).map_err(invalid)?;
            count += 1;
            Ok(())
        },
    )?;
    let mut image = Vec::with_capacity(list.len() + 4);
    image.extend_from_slice(b"JM");
    image.extend_from_slice(&count.to_le_bytes());
    image.extend_from_slice(&list);
    let items = inventory_from_list(&image, item_tables)?;

    let attack = SkillBinding {
        skill: 0,
        left: false,
        item: None,
    };
    let mut waypoint = [0; WAYPOINT_RECORD_LEN];
    waypoint[0..2].copy_from_slice(&0x102_u16.to_le_bytes());
    waypoint[2] = 1;
    Ok(PlayerSaveState {
        name: header.name.to_vec(),
        file_flags: status & !STATUS_NEW_CHARACTER,
        class_id: header.class_id,
        create_time: 0,
        weapon_swapped: false,
        hotkeys: [SkillBinding::UNASSIGNED; 16],
        left: Some(attack),
        right: SkillBinding {
            skill: i32::from(start_skill),
            ..attack
        },
        left_swap: attack,
        right_swap: attack,
        act: 0,
        appearance: [0xff; 32],
        // Only a full character load restores the client's guild rank.
        guild_rank: 0,
        quests: [[0; QUEST_RECORD_LEN]; 3],
        waypoints: [waypoint; 3],
        npc_intro: [[0; 8]; 3],
        npc_intro2: [[0; 8]; 3],
        stats: base.act_one_stats(),
        skills: vec![0; usize::from(super::save_file::MAX_SKILLS_PER_CLASS)],
        items,
        corpse: None,
        merc: None,
        golem: None,
    })
}

pub(super) enum StarterMode {
    V96 { expansion: bool },
    Native { expansion: bool },
}

/// Roll and place the installed entries in order, leaving serialization to the save format.
pub(super) fn roll_starters(
    tables: &StarterTables,
    item_tables: &ItemSaveTables,
    class_id: u8,
    mode: StarterMode,
    rng: &mut GameRng,
    mut emit: impl FnMut(Item) -> io::Result<()>,
) -> io::Result<(CharStatsBase, u16)> {
    let class = tables
        .classes
        .get(usize::from(class_id))
        .ok_or_else(|| invalid("invalid character class"))?;
    let expansion = match mode {
        StarterMode::V96 { expansion } | StarterMode::Native { expansion } => expansion,
    };
    let is_native = matches!(mode, StarterMode::Native { .. });
    let grid = match mode {
        StarterMode::V96 { .. } => tables.grids.for_class(class_id),
        StarterMode::Native { expansion } => Layout::Native
            .class_row(i32::from(class_id), expansion, false)
            .and_then(|row| tables.grids.dimensions(row))
            .map(|(width, height)| [width, height]),
    }
    .ok_or_else(|| unsupported("the class has no installed inventory grid"))?;
    let mut inventory = StarterInventory::new(grid, tables.default_belt_boxes);
    for (index, entry) in class.items.iter().enumerate() {
        if entry.count == 0 {
            continue;
        }
        if is_native && u32::from(entry.quality) != Q_NORMAL {
            return Err(unsupported(format!("unsupported native starter quality {}", entry.quality)));
        }
        let Some(facts) = tables.items.get(&entry.code) else {
            if is_native {
                return Err(invalid(format!("unknown native starter {}", String::from_utf8_lossy(&entry.code))));
            }
            continue;
        };
        for _ in 0..entry.count {
            if !expansion && facts.version >= EXPANSION_ITEM_VERSION {
                // Reject expansion bases before allocating an item or drawing its seeds.
                return Err(unsupported(
                    "a Classic starter with an expansion base has no traced placement",
                ));
            }
            let item = create_starter(
                tables,
                item_tables,
                facts,
                entry,
                index,
                class.start_skill,
                class_id,
                expansion,
                rng,
                &mut inventory,
            )?;
            emit(item)?;
        }
    }
    let start_skill = if (0..tables.skill_count).contains(&i32::from(class.start_skill)) {
        class.start_skill as u16
    } else {
        0
    };
    Ok((class.base, start_skill))
}

#[allow(clippy::too_many_arguments)]
fn create_starter(
    tables: &StarterTables,
    item_tables: &ItemSaveTables,
    facts: &ItemFacts,
    entry: &StarterEntry,
    index: usize,
    start_skill: i16,
    class_id: u8,
    expansion: bool,
    rng: &mut GameRng,
    inventory: &mut StarterInventory,
) -> io::Result<Item> {
    let code_text = String::from_utf8_lossy(&entry.code).trim_end().to_owned();
    if facts.var_inv_gfx != 0 || facts.auto_prefix {
        return Err(unsupported(format!(
            "starter {code_text} rolls inventory graphics or an automatic affix"
        )));
    }
    let kind = facts.primary_type.as_str();
    let (beltable, quiver) = tables.type_flags.get(kind).copied().unwrap_or_default();
    let weapon = item_tables.item_is(&code_text, "weap");
    let armor = item_tables.item_is(&code_text, "armo");
    if item_tables.item_is(&code_text, "gold")
        || (!facts.compact && (tables.is_a(kind, "scro") || tables.is_a(kind, "book")))
        || item_tables.item_is(&code_text, "char")
        || (item_tables.item_is(&code_text, "body") && !item_tables.item_is(&code_text, "play"))
        || tables.is_a(kind, "belt")
    {
        return Err(unsupported(format!(
            "starter {code_text} needs an item field that is not ported"
        )));
    }

    // Draw the unit and modifier seeds before initializing the item.
    let unit = rng.create_unit(UnitType::Item);
    let mut seed = unit.seed.expect("an item unit has a seed");
    let init_seed = seed.low();

    // Use the unit seed for base stat rolls.
    let mut quantity = None;
    let (mut defense, mut max_dur, mut rolled_dur) = (None, None, None);
    if quiver {
        let amount = seed.draw_below(facts.max_stack - facts.min_stack) as i32 + facts.min_stack;
        quantity = Some(amount.max(1));
    } else if armor {
        let half = facts.durability >> 1;
        rolled_dur =
            (facts.durability != 0).then(|| (seed.draw_below(half as i32) + half).min(0xff));
        max_dur = Some(facts.durability.min(0xff));
        let span = (facts.max_ac - facts.min_ac + 1) as u32;
        defense = Some(seed.roll_offset(facts.min_ac, span));
    } else if weapon {
        if facts.stackable {
            let amount =
                seed.draw_below(facts.max_stack - facts.min_stack) as i32 + facts.min_stack;
            quantity = Some(if amount == 0 { 1 } else { amount });
        }
        let half = facts.durability >> 1;
        rolled_dur =
            (facts.durability != 0).then(|| (seed.draw_below(half as i32) + half).min(0xff));
        max_dur = Some(facts.durability.min(0xff));
    } else if facts.stackable {
        let mut spawn = facts.spawn_stack;
        if spawn < facts.min_stack || spawn == 0 {
            spawn = facts.min_stack;
            if facts.min_stack <= facts.max_stack {
                spawn = facts.max_stack;
            }
        }
        let amount = seed.draw_below(spawn - facts.min_stack) as i32 + facts.min_stack;
        quantity = Some(amount);
    }

    // Remove rolled staff modifiers (list 0x40), grant the class start skill on the first entry
    // and fill stacks.
    let mut list = Vec::new();
    if index == 0 && start_skill >= 0 && i32::from(start_skill) < tables.skill_count {
        list.push(Stat {
            id: tables.single_skill_stat,
            param: start_skill as u32,
            value: 1,
        });
    }
    if facts.stackable {
        quantity = Some(facts.max_stack.min(0x1ff));
    }

    // Place the starter according to its entry.
    let placement = if beltable {
        match inventory.place_in_belt(kind, facts.autobelt) {
            Some(slot) => Placement::Belt(slot),
            None => grid_placement(inventory, facts, &code_text)?,
        }
    } else if entry.body_loc != 0 {
        // Try equipping before falling back to inventory.
        if equips_into_empty_slot(tables, item_tables, facts, &entry.code, entry.body_loc, class_id, inventory) {
            inventory.body[usize::from(entry.body_loc)] = Some(entry.code);
            Placement::Equip(entry.body_loc)
        } else {
            grid_placement(inventory, facts, &code_text)?
        }
    } else {
        grid_placement(inventory, facts, &code_text)?
    };
    // Outside the belt branch a bow quiver holds 250 arrows when the entry names a body
    // location and 100 otherwise; every other item gets its maximum durability.
    let mut cur_dur = rolled_dur;
    if !beltable {
        if tables.is_a(kind, "bowq") {
            quantity = Some(if entry.body_loc != 0 { 250 } else { 100 });
        } else {
            cur_dur = max_dur.filter(|&dur| dur != 0);
        }
    }

    let (mode, body_loc, x, y, page) = match placement {
        // Body grid cells use the body location as X and zero as Y.
        Placement::Equip(location) => (MODE_EQUIP, u32::from(location), u32::from(location), 0, 0),
        Placement::Belt(slot) => (MODE_BELT, 0, u32::from(slot), 0, 0),
        Placement::Inventory { x, y } => (MODE_STORED, 0, u32::from(x), u32::from(y), 1),
    };
    let flags = STARTER_SAVED_FLAGS | if facts.compact { F_COMPACT } else { 0 };
    let ext = (!facts.compact).then(|| Extended {
        n_socketed: 0,
        seed: init_seed,
        ilvl: STARTER_ITEM_LEVEL,
        quality: Quality::Normal(NormalData::default()),
        gfx: None,
        auto_affix: None,
        runeword: None,
        defense: defense.map(i64::from),
        max_dur: max_dur.map(i64::from),
        cur_dur: cur_dur.map(i64::from),
        gold: None,
        quantity: quantity.map(|amount| amount as u32),
        sockets: None,
        set_mask: None,
        lists: vec![list],
    });
    Ok(Item {
        flags,
        format: if expansion {
            ITEM_FORMAT_EXPANSION
        } else {
            ITEM_FORMAT_CLASSIC
        },
        mode,
        ground: None,
        body_loc,
        x,
        y,
        page,
        ear: None,
        code: entry.code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext,
        socketed: Vec::new(),
    })
}

/// Skip stat requirements for starters. The slot must be empty, fit the item type and allow the
/// combination with the other hand.
fn equips_into_empty_slot(
    tables: &StarterTables,
    item_tables: &ItemSaveTables,
    facts: &ItemFacts,
    code: &[u8; 4],
    location: u8,
    class_id: u8,
    inventory: &StarterInventory,
) -> bool {
    const RIGHT_ARM: u8 = 4;
    const LEFT_ARM: u8 = 5;
    const SWAP_RIGHT: u8 = 11;
    const SWAP_LEFT: u8 = 12;
    let Some(body) = tables.type_bodies.get(&facts.primary_type) else {
        return false;
    };
    let (first, second) = body.locations;
    let arm = |slot: u8| slot == RIGHT_ARM || slot == LEFT_ARM;
    let fits = location == first
        || location == second
        || (location == SWAP_RIGHT && (arm(first) || arm(second)))
        || (location == SWAP_LEFT && (arm(first) || arm(second)));
    if !fits || inventory.body.get(usize::from(location)).is_none_or(Option::is_some) {
        return false;
    }
    let paired = match location {
        RIGHT_ARM => LEFT_ARM,
        LEFT_ARM => RIGHT_ARM,
        SWAP_RIGHT => SWAP_LEFT,
        SWAP_LEFT => SWAP_RIGHT,
        _ => return true,
    };
    let Some(paired) = inventory.body[usize::from(paired)] else {
        return true;
    };
    let Some(paired_facts) = tables.items.get(&paired) else {
        return false;
    };
    can_hold_together(tables, item_tables, (&paired, paired_facts), (code, facts), class_id)
}

/// Check whether a player can hold both items together.
fn can_hold_together(
    tables: &StarterTables,
    item_tables: &ItemSaveTables,
    paired: (&[u8; 4], &ItemFacts),
    new: (&[u8; 4], &ItemFacts),
    class_id: u8,
) -> bool {
    const CLASS_BARBARIAN: u8 = 4;
    const CLASS_ASSASSIN: u8 = 6;
    let text = |code: &[u8; 4]| String::from_utf8_lossy(code).trim_end().to_owned();
    let body = |facts: &ItemFacts| tables.type_bodies.get(&facts.primary_type).cloned().unwrap_or_default();
    let shoots = |a: &ItemFacts, b: &[u8; 4]| {
        let target = body(a).shoots;
        !target.is_empty() && item_tables.item_is(&text(b), &target)
    };
    if shoots(paired.1, new.0) || shoots(new.1, paired.0) {
        return true;
    }
    if body(paired.1).quiver || body(new.1).quiver {
        return false;
    }
    for facts in [paired.1, new.1] {
        if facts.two_handed && !(class_id == CLASS_BARBARIAN && facts.one_or_two_handed) {
            return false;
        }
    }
    let weapon = |code: &[u8; 4]| item_tables.item_is(&text(code), "weap");
    if weapon(paired.0) && weapon(new.0) {
        if class_id == CLASS_BARBARIAN {
            return true;
        }
        return class_id == CLASS_ASSASSIN
            && item_tables.item_is(&text(paired.0), "h2h")
            && item_tables.item_is(&text(new.0), "h2h");
    }
    weapon(paired.0) || weapon(new.0)
}

fn grid_placement(
    inventory: &mut StarterInventory,
    facts: &ItemFacts,
    code: &str,
) -> io::Result<Placement> {
    inventory
        .place_in_grid(facts.width, facts.height)
        .map(|(x, y)| Placement::Inventory { x, y })
        .ok_or_else(|| unsupported(format!("starter {code} does not fit the inventory")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A starter equips only into an empty body location its type fits and beside a paired
    /// hand item it can be held with; otherwise it goes to the inventory.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn starter_equips_follow_the_body_location_and_paired_hand_rules() {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        let mut archives = DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
        let prepared = super::super::PreparedCharacterTables::read(&mut archives).unwrap();
        let starter = prepared.validation.starter.as_ref().expect("the starter tables");
        let items = &prepared.validation.item_tables;
        let equips = |inventory: &StarterInventory, code: &[u8; 4], location: u8, class: u8| {
            let facts = starter.items.get(code).expect("a known base");
            equips_into_empty_slot(starter, items, facts, code, location, class, inventory)
        };
        const HEAD: u8 = 1;
        const RIGHT_ARM: u8 = 4;
        const LEFT_ARM: u8 = 5;
        const SORCERESS: u8 = 1;
        const BARBARIAN: u8 = 4;
        let mut inventory = StarterInventory::new([10, 4], 4);
        assert!(equips(&inventory, b"jav ", RIGHT_ARM, 0));
        assert!(!equips(&inventory, b"buc ", HEAD, 0), "a shield on the head");
        assert!(!equips(&inventory, b"jav ", 0x10, 0), "a location past the body");
        inventory.body[usize::from(RIGHT_ARM)] = Some(*b"jav ");
        assert!(!equips(&inventory, b"hax ", RIGHT_ARM, BARBARIAN), "an occupied hand");
        assert!(equips(&inventory, b"buc ", LEFT_ARM, 0), "a shield beside a weapon");
        // Two one-handed weapons: a Barbarian only.
        inventory.body[usize::from(RIGHT_ARM)] = Some(*b"hax ");
        assert!(equips(&inventory, b"hax ", LEFT_ARM, BARBARIAN));
        assert!(!equips(&inventory, b"hax ", LEFT_ARM, SORCERESS));
        // A two-handed staff beside a shield.
        inventory.body[usize::from(RIGHT_ARM)] = None;
        inventory.body[usize::from(LEFT_ARM)] = Some(*b"buc ");
        assert!(!equips(&inventory, b"sst ", RIGHT_ARM, SORCERESS));
        // A bow and its arrows.
        inventory.body[usize::from(LEFT_ARM)] = Some(*b"sbw ");
        assert!(equips(&inventory, b"aqv ", RIGHT_ARM, 0));
        // Arrows beside crossbow bolts.
        inventory.body[usize::from(LEFT_ARM)] = Some(*b"cqv ");
        assert!(!equips(&inventory, b"aqv ", RIGHT_ARM, 0));
    }

    #[test]
    fn scored_grid_placement_fills_the_far_corner_first() {
        let mut inventory = StarterInventory::new([10, 4], 4);
        assert_eq!(inventory.place_in_grid(1, 1), Some((9, 3)));
        assert_eq!(inventory.place_in_grid(1, 1), Some((9, 2)));
        assert_eq!(inventory.place_in_grid(1, 1), Some((9, 1)));
        assert_eq!(inventory.place_in_grid(1, 1), Some((9, 0)));
        // A full right column: column 8 touches it and the bottom edge.
        assert_eq!(inventory.place_in_grid(1, 1), Some((8, 3)));
    }

    #[test]
    fn scored_grid_placement_takes_a_full_score_at_once() {
        let mut inventory = StarterInventory::new([2, 2], 4);
        assert_eq!(inventory.place_in_grid(2, 2), Some((0, 0)));
        assert_eq!(inventory.place_in_grid(1, 1), None);
    }

    #[test]
    fn belt_fills_matching_columns_then_free_slots_with_autobelt() {
        let mut inventory = StarterInventory::new([10, 4], 4);
        for slot in 0..4 {
            assert_eq!(inventory.place_in_belt("hpot", true), Some(slot));
        }
        assert_eq!(inventory.place_in_belt("hpot", true), None);
        let mut inventory = StarterInventory::new([10, 4], 8);
        assert_eq!(inventory.place_in_belt("hpot", true), Some(0));
        assert_eq!(inventory.place_in_belt("hpot", true), Some(4));
        assert_eq!(inventory.place_in_belt("scro", false), None);
    }

    #[test]
    fn zero_durability_weapon_and_armor_starters_omit_current_durability_and_round_trip() {
        use d2_items::d2r_item_codec::{d2r_from_item, item_from_d2r};
        use d2_save::character::SavedItem;
        use d2_tables::TxtSaveTables;

        use crate::seed::streams::HostClock;

        const STATS: &[u8] = concat!(
            "ID\tStat\tSave Bits\tSave Add\tSave Param Bits\tCSvBits\tSend Bits\tSend Param Bits\tSigned\n",
            "31\tarmorclass\t11\t10\t0\t0\t0\t0\t0\n",
            "72\tdurability\t9\t0\t0\t0\t0\t0\t0\n",
            "73\tmaxdurability\t8\t0\t0\t0\t0\t0\t0\n",
        )
        .as_bytes();
        const TYPES: &[u8] = b"Code\tEquiv1\tEquiv2\nbow\tweap\t\nweap\t\t\nhelm\tarmo\t\narmo\t\t\n";
        const WEAPONS: &[u8] = b"code\ttype\tinvwidth\tinvheight\tdurability\nsbw\tbow\t2\t3\t0\nhax\tbow\t1\t3\t24\n";
        const ARMOR: &[u8] = b"code\ttype\tinvwidth\tinvheight\tdurability\tminac\tmaxac\ncap\thelm\t2\t2\t0\t3\t5\n";
        const MISC: &[u8] = b"code\ttype\tinvwidth\tinvheight\n";

        let stat_cost = Table::parse("itemstatcost.txt", STATS);
        let types = Table::parse("itemtypes.txt", TYPES);
        let weapons = Table::parse("weapons.txt", WEAPONS);
        let armor = Table::parse("armor.txt", ARMOR);
        let misc = Table::parse("misc.txt", MISC);
        let item_tables = ItemSaveTables::from_tables(&stat_cost, &types, &weapons, &armor, &misc).unwrap();
        let save_tables = TxtSaveTables::from_tables(&stat_cost, &types, [&weapons, &armor, &misc]);

        let tables = StarterTables {
            classes: Vec::new(),
            items: HashMap::new(),
            type_flags: HashMap::from([
                ("bow".to_owned(), (false, false)),
                ("helm".to_owned(), (false, false)),
            ]),
            type_bodies: HashMap::new(),
            equivalents: HashMap::from([
                ("bow".to_owned(), vec!["weap".to_owned()]),
                ("helm".to_owned(), vec!["armo".to_owned()]),
            ]),
            grids: BackpackGrids::default(),
            default_belt_boxes: 4,
            skill_count: 0,
            single_skill_stat: 107,
        };
        let make_facts = |primary_type: &str, durability: u32, width: u8, height: u8, min_ac: i32, max_ac: i32| ItemFacts {
            primary_type: primary_type.to_owned(),
            version: 0,
            stackable: false,
            min_stack: 0,
            max_stack: 0,
            spawn_stack: 0,
            durability,
            min_ac,
            max_ac,
            compact: false,
            width,
            height,
            autobelt: false,
            var_inv_gfx: 0,
            auto_prefix: false,
            two_handed: false,
            one_or_two_handed: false,
        };

        let mut rng = GameRng::create(42, &mut HostClock);
        let mut inventory = StarterInventory::new([10, 4], 4);
        for (code, facts, expected_max, expected_cur) in [
            (*b"sbw ", make_facts("bow", 0, 2, 3, 0, 0), Some(0), None),
            (*b"cap ", make_facts("helm", 0, 2, 2, 3, 5), Some(0), None),
            (*b"hax ", make_facts("bow", 24, 1, 3, 0, 0), Some(24), Some(24)),
        ] {
            let entry = StarterEntry { code, body_loc: 0, count: 1, quality: Q_NORMAL as u8 };
            let item = create_starter(
                &tables,
                &item_tables,
                &facts,
                &entry,
                0,
                -1,
                0,
                true,
                &mut rng,
                &mut inventory,
            )
            .unwrap();
            let ext = item.ext.as_ref().expect("non-compact starter has extended fields");
            assert_eq!(ext.max_dur, expected_max);
            assert_eq!(ext.cur_dur, expected_cur);

            let encoded = d2r_from_item(&item, &Default::default(), 0, 105, &save_tables).unwrap();
            let (decoded, d2r) = item_from_d2r(&encoded, &save_tables).unwrap();
            assert_eq!(decoded, item);
            assert_eq!(d2r, Default::default());

            let saved = SavedItem { item, pad_bits: 0, d2r: Default::default(), socketed: Vec::new() };
            super::super::native_items::record(&saved, &save_tables).unwrap();
        }
    }
}
