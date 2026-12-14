//! Restore hirelings and Iron Golems from character saves.
//!
//! Plan the hireling before placement so the host can send the 0x81 pet update and 0x27 level
//! message before quest and load data. Create the unit when placing its owner.

use std::io;
use std::sync::Arc;

use d2_save::save_header::SavedHireling;

use super::summon::uflag;
use super::*;
use crate::data_source::{DataSource, strings::StringIds};
use crate::monster::ai::HirelingRow;
use crate::monster::live::{Area, SpawnSpec, attach_monster_path, push_monster_without_room};
use crate::monster::unit_queue::QueuedMsg;

pub(crate) const HIRELING_MEMBER: &str = r"data\global\excel\hireling.bin";
const SKILLS_MEMBER: &str = r"data\global\excel\skills.bin";
/// Packed hireling record size.
const HIRELING_STRIDE: usize = 0x118;
/// Skill record size and offset of the 16-bit required level.
const SKILLS_STRIDE: usize = 0x23C;
const SKILLS_REQLEVEL: usize = 0x174;
pub(crate) const PETTYPE_GOLEM: usize = 3;
const IRON_GOLEM: i32 = 291;
/// Hireling pet type.
pub(crate) const PETTYPE_HIREABLE: usize = 7;
/// NPC message for applying a hireling level.
pub(crate) const LEVEL_MESSAGE: u16 = 0x0D7C;
/// Modifier applied when hiring or replacing a hireling.
const UMOD_MERC: u8 = 0x13;
/// Iron Golem skill ID.
pub(crate) const SKILL_IRON_GOLEM: i32 = 90;
/// Bit 0x10000 marks a dead hireling in the save header.
const ALIGN_GOOD_LIVE: i32 = 1;

/// Stats assigned by hireling level.
mod mstat {
    pub(super) const STRENGTH: u32 = 0;
    pub(super) const DEXTERITY: u32 = 2;
    pub(super) const HITPOINTS: u32 = 6;
    pub(super) const MAXHP: u32 = 7;
    pub(super) const LEVEL: u32 = 12;
    pub(super) const EXPERIENCE: u32 = 13;
    pub(super) const TOHIT: u32 = 19;
    pub(super) const MINDAMAGE: u32 = 21;
    pub(super) const MAXDAMAGE: u32 = 22;
    pub(super) const SECONDARY_MINDAMAGE: u32 = 23;
    pub(super) const SECONDARY_MAXDAMAGE: u32 = 24;
    pub(super) const NEXTEXP: u32 = 30;
    pub(super) const ARMORCLASS: u32 = 31;
    pub(super) const FIRERESIST: u32 = 39;
    pub(super) const LIGHTRESIST: u32 = 41;
    pub(super) const COLDRESIST: u32 = 43;
    pub(super) const POISONRESIST: u32 = 45;
    pub(super) const HPREGEN: u32 = 74;
}

/// Hireling record with resolved name string IDs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HirelingTxt {
    pub(crate) version: u16,
    pub(crate) id: i32,
    pub(crate) class_id: i32,
    pub(crate) act: i32,
    pub(crate) difficulty: i32,
    pub(crate) seller: i32,
    pub(crate) level: i32,
    pub(crate) exp_per_lvl: i32,
    pub(crate) hp: i32,
    pub(crate) hp_per_lvl: i32,
    pub(crate) defense: i32,
    pub(crate) def_per_lvl: i32,
    pub(crate) str: i32,
    pub(crate) str_per_lvl: i32,
    pub(crate) dex: i32,
    pub(crate) dex_per_lvl: i32,
    pub(crate) ar: i32,
    pub(crate) ar_per_lvl: i32,
    pub(crate) dmg_min: i32,
    pub(crate) dmg_max: i32,
    pub(crate) dmg_per_lvl: i32,
    pub(crate) resist: i32,
    pub(crate) resist_per_lvl: i32,
    pub(crate) default_chance: i32,
    pub(crate) skills: [i32; 6],
    pub(crate) chance: [i32; 6],
    pub(crate) chance_per_lvl: [i32; 6],
    pub(crate) mode: [u8; 6],
    pub(crate) skill_level: [u8; 6],
    pub(crate) lvl_per_lvl: [u8; 6],
    pub(crate) name_first: u16,
    pub(crate) name_last: u16,
}

fn i32_at(row: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(row[at..at + 4].try_into().expect("4 bytes"))
}

/// Hiring offers and restored hirelings must agree on both ends of the name range.
pub(crate) fn hireling_names(row: &[u8], strings: &StringIds) -> io::Result<(u16, u16)> {
    let name = |at| strings.resolve(crate::item::tables::c_str(row, at, 32)).map_err(io::Error::other);
    Ok((name(0xD3)?, name(0xF3)?))
}

impl HirelingTxt {
    fn parse(row: &[u8], strings: &StringIds) -> io::Result<Self> {
        let (name_first, name_last) = hireling_names(row, strings)?;
        let ints = |at: usize| -> [i32; 6] { std::array::from_fn(|k| i32_at(row, at + 4 * k)) };
        let bytes = |at: usize| -> [u8; 6] { std::array::from_fn(|k| row[at + k]) };
        Ok(Self {
            version: u16::from_le_bytes([row[0], row[1]]),
            id: i32_at(row, 0x04),
            class_id: i32_at(row, 0x08),
            act: i32_at(row, 0x0C),
            difficulty: i32_at(row, 0x10),
            seller: i32_at(row, 0x14),
            level: i32_at(row, 0x1C),
            exp_per_lvl: i32_at(row, 0x20),
            hp: i32_at(row, 0x24),
            hp_per_lvl: i32_at(row, 0x28),
            defense: i32_at(row, 0x2C),
            def_per_lvl: i32_at(row, 0x30),
            str: i32_at(row, 0x34),
            str_per_lvl: i32_at(row, 0x38),
            dex: i32_at(row, 0x3C),
            dex_per_lvl: i32_at(row, 0x40),
            ar: i32_at(row, 0x44),
            ar_per_lvl: i32_at(row, 0x48),
            dmg_min: i32_at(row, 0x50),
            dmg_max: i32_at(row, 0x54),
            dmg_per_lvl: i32_at(row, 0x58),
            resist: i32_at(row, 0x5C),
            resist_per_lvl: i32_at(row, 0x60),
            default_chance: i32_at(row, 0x64),
            skills: ints(0x78),
            chance: ints(0x90),
            chance_per_lvl: ints(0xA8),
            mode: bytes(0xC0),
            skill_level: bytes(0xC6),
            lvl_per_lvl: bytes(0xCC),
            name_first,
            name_last,
        })
    }

    /// Inputs for hireling AI.
    pub(crate) fn ai_row(&self) -> HirelingRow {
        HirelingRow {
            level: self.level,
            default_chance: self.default_chance,
            skills: self.skills,
            chance: self.chance,
            chance_per_level: self.chance_per_lvl,
            mode: self.mode,
        }
    }
}

/// Hireling rows and ID index, skill level requirements and pet type flags.
#[derive(Debug, Default)]
pub(crate) struct HirelingTables {
    rows: Vec<HirelingTxt>,
    /// First row per expansion flag and ID, or -1 if absent.
    id_lines: Vec<i32>,
    skill_req: Vec<i16>,
}

impl HirelingTables {
    /// Load hireling records and resolve name ranges from the string tables.
    pub(crate) fn load(archives: &mut DataSource, strings: &StringIds) -> io::Result<Self> {
        let hireling = crate::preset_resources::read_table(archives, HIRELING_MEMBER)?.bytes;
        let skills = crate::preset_resources::read_table(archives, SKILLS_MEMBER)?.bytes;
        let (_, rows) = crate::preset_resources::table_records(&hireling, "hireling.bin", HIRELING_STRIDE)?;
        let rows = rows.chunks_exact(HIRELING_STRIDE).map(|r| HirelingTxt::parse(r, strings)).collect::<io::Result<Vec<_>>>()?;
        let mut id_lines = vec![-1; 0x200];
        for (line, row) in rows.iter().enumerate() {
            if (0..0x100).contains(&row.id) {
                let slot = usize::from(row.version >= 100) * 0x100 + row.id as usize;
                if id_lines[slot] < 0 {
                    id_lines[slot] = line as i32;
                }
            }
        }
        let (_, records) = crate::preset_resources::table_records(&skills, "skills.bin", SKILLS_STRIDE)?;
        let skill_req = records
            .chunks_exact(SKILLS_STRIDE)
            .map(|r| i16::from_le_bytes([r[SKILLS_REQLEVEL], r[SKILLS_REQLEVEL + 1]]))
            .collect();
        Ok(Self { rows, id_lines, skill_req })
    }

    #[cfg(test)]
    pub(crate) fn from_rows(rows: Vec<HirelingTxt>, skill_req: Vec<i16>) -> Self {
        let mut id_lines = vec![-1; 0x200];
        for (line, row) in rows.iter().enumerate() {
            let slot = usize::from(row.version >= 100) * 0x100 + row.id as usize;
            if id_lines[slot] < 0 {
                id_lines[slot] = line as i32;
            }
        }
        Self { rows, id_lines, skill_req }
    }

    fn version(expansion: bool) -> u16 {
        if expansion { 100 } else { 0 }
    }

    /// Select a hireling row by expansion flag, ID and level.
    pub(crate) fn text(&self, expansion: bool, id: i32, level: i32) -> Option<&HirelingTxt> {
        if id >= 0x100 {
            return None;
        }
        let version = Self::version(expansion);
        let line = *self.id_lines.get(usize::from(expansion) * 0x100 + usize::try_from(id).ok()?)?;
        if line < 0 {
            return None;
        }
        let mut result: Option<&HirelingTxt> = None;
        for entry in &self.rows[line as usize..] {
            if entry.id == id && entry.version == version {
                match result {
                    Some(found) if entry.level > level => return Some(found),
                    _ => result = Some(entry),
                }
            } else if entry.id > id {
                return result;
            }
        }
        result
    }

    /// First row for the act and difficulty.
    fn first_of_act(&self, expansion: bool, act: i32, difficulty: i32) -> Option<&HirelingTxt> {
        let version = Self::version(expansion);
        self.rows
            .iter()
            .find(|r| r.act == act.wrapping_add(1) && r.difficulty == difficulty.wrapping_add(1) && r.version == version)
    }

    /// Find the zero-based act by class, then by name. Default to zero.
    pub(crate) fn merc_act(&self, expansion: bool, class: i32, name_id: u16) -> i32 {
        let version = Self::version(expansion);
        let by_class = self.rows.iter().find(|r| r.class_id == class && r.version == version);
        let by_name = || self.rows.iter().find(|r| r.name_first <= name_id && r.name_last >= name_id && r.version == version);
        by_class.or_else(by_name).map_or(0, |r| r.act.wrapping_sub(1))
    }

    fn skill_req(&self, skill: i32) -> Option<i32> {
        self.skill_req.get(usize::try_from(skill).ok()?).map(|&r| i32::from(r))
    }
}

/// Base experience for a hireling.
pub(crate) fn base_experience(level: i32, exp_per_lvl: i32) -> i32 {
    level.wrapping_add(1).wrapping_mul(level).wrapping_mul(level).wrapping_mul(exp_per_lvl)
}

/// Pet metadata stored on the owner's list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PetData {
    pub(crate) seed: u32,
    pub(crate) name_id: u32,
    pub(crate) kind: i32,
}

/// Hireling header data and the GUID needed to save its equipment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MercSaveData {
    pub(crate) guid: u32,
    pub(crate) seed: u32,
    pub(crate) name_index: u16,
    pub(crate) hireling_id: u16,
    pub(crate) experience: u32,
    pub(crate) dead: bool,
}

/// The area's hireling state.
#[derive(Clone, Debug, Default)]
pub(crate) struct MercState {
    pub(crate) tables: Option<Arc<HirelingTables>>,
    /// Pet data indexed by owner and pet GUID.
    pub(crate) pet_data: BTreeMap<(UnitId, u32), PetData>,
    /// Hireling unit flag.
    pub(crate) mercs: BTreeSet<UnitId>,
    /// The load steps, for assertions next to the wire.
    pub(crate) log: Vec<MercEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MercEvent {
    Created { owner: UnitId, unit: UnitId, guid: u32, class: i32, level: i32, dead: bool },
    Freed { unit: UnitId },
    /// Missing Iron Golem skill during save restoration (error 0x17).
    GolemLoadError { client: usize, code: u8 },
    Unported { what: &'static str },
}

/// Hireling load decisions made before creating the unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MercLoad {
    pub(crate) hireling_id: u16,
    /// Name used to create and announce the hireling, within the row's range.
    pub(crate) name_id: u16,
    /// Name restored to the pet entry after creation, used for revival and saving.
    pub(crate) pet_name_id: u16,
    pub(crate) seed: u32,
    pub(crate) experience: u32,
    pub(crate) class_id: i32,
    pub(crate) dead: bool,
    /// A successful hire retains the pet, updates ownership and appearance and sends 0x81.
    pub(crate) recast: bool,
    /// Level reached by the experience walk. Free the unit if no level is available.
    pub(crate) level: Option<i32>,
}

/// Build a hireling update (0x81).
pub(crate) fn pet_params_packet(pet_type: u8, class: u16, owner: u32, guid: u32, seed: u32, name_id: u32) -> Vec<u8> {
    let mut p = vec![0x81, pet_type];
    p.extend_from_slice(&class.to_le_bytes());
    p.extend_from_slice(&owner.to_le_bytes());
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&seed.to_le_bytes());
    p.extend_from_slice(&name_id.to_le_bytes());
    p
}

impl Area {
    /// After each player join, send visible listed pets in pet type order. Hirelings use 0x81 with
    /// seed and name. Other pets use 0x7A action 1.
    pub(crate) fn pet_list_packets(&self, owner_guid: u32) -> Vec<Vec<u8>> {
        let summon = &self.st.combat.summon;
        let Some(owner) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.guid == owner_guid).map(|u| u.id) else {
            return Vec::new();
        };
        let Some(lists) = summon.pets.get(&owner) else { return Vec::new() };
        let mut packets = Vec::new();
        for (pet_type, list) in lists.iter().enumerate() {
            for &guid in &list.pets {
                let Some(unit) = self.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid && !summon.freed.contains(&u.id)) else {
                    continue;
                };
                if summon.merc_dying.contains(&unit.id) {
                    continue;
                }
                let class = unit.class_id as u16;
                packets.push(if pet_type == PETTYPE_HIREABLE {
                    let data = self.st.combat.merc.pet_data.get(&(owner, guid));
                    pet_params_packet(PETTYPE_HIREABLE as u8, class, owner_guid, guid, data.map_or(0, |d| d.seed), data.map_or(0, |d| d.name_id))
                } else {
                    super::summon::pet_packet(1, pet_type as u8, class, owner_guid, guid)
                });
            }
        }
        packets
    }
}

/// Validate the save, act and hireling rows, clamp the name and derive the level from experience.
pub(crate) fn plan_load(
    tables: &HirelingTables,
    expansion: bool,
    difficulty: u8,
    player_act: u8,
    max_level: i32,
    hireable_max: i32,
    saved: &SavedHireling,
) -> Option<MercLoad> {
    if saved.experience == 0 && saved.seed == 0 && saved.name_index == 0 {
        return None;
    }
    let id = i32::from(saved.hireling_id);
    let first = tables.text(expansion, id, 1)?;
    let mut name_id = saved.name_index.wrapping_add(first.name_first);
    if name_id > first.name_last {
        name_id = first.name_first;
    }
    // A wrapped sum can fall below the first name. Creation corrects its
    // local copy, but the subsequent pet update uses the saved sum.
    let pet_name_id = name_id;
    // Create the hireling from the saved identity, seed and death flag.
    let merc_act = tables.merc_act(expansion, 0, name_id);
    if !expansion && !(merc_act >= 0 && i32::from(player_act) == merc_act) {
        return None;
    }
    // An explicit name requires a level-one hireling row.
    let row = tables.text(expansion, id, 1)?;
    let class_id = if first.class_id != 0 { first.class_id } else { row.class_id };
    if name_id < row.name_first || name_id > row.name_last {
        name_id = row.name_first;
    }
    // Missing act or difficulty rows prevent hiring. A zero pet limit prevents retaining the
    // hireling.
    let roll_act = tables.merc_act(expansion, 0, name_id);
    let recast = tables.first_of_act(expansion, roll_act, i32::from(difficulty)).is_some() && hireable_max != 0;
    // The level walk on the saved experience.
    let mut row = tables.text(expansion, id, 1);
    let mut level = 1;
    let mut walked = None;
    while let Some(current) = row {
        let next = level + 1;
        if next > max_level || saved.experience < base_experience(next, current.exp_per_lvl) as u32 {
            walked = Some(level);
            break;
        }
        row = tables.text(expansion, id, next);
        level = next;
    }
    Some(MercLoad {
        hireling_id: saved.hireling_id,
        name_id,
        pet_name_id,
        seed: saved.seed,
        experience: saved.experience,
        class_id,
        dead: saved.dead,
        recast,
        level: walked,
    })
}

/// Stats in level application order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LevelStats {
    pub(crate) stats: Vec<(u32, i32)>,
    pub(crate) skills: Vec<(i32, i32)>,
}

/// Interpolate stats and innate skills from the hireling row at this level. Return `None` if
/// missing.
pub(crate) fn level_stats(
    tables: &HirelingTables,
    expansion: bool,
    kind: i32,
    level: i32,
    experience: i32,
    max_level: i32,
    skills_count: i32,
) -> Option<LevelStats> {
    let row = tables.text(expansion, kind, level)?;
    let diff = level.wrapping_sub(row.level);
    let mut stats = Vec::new();
    let next = if level < max_level - 1 { base_experience(level + 1, row.exp_per_lvl) } else { 0 };
    stats.push((mstat::NEXTEXP, next));
    let floor = base_experience(level, row.exp_per_lvl);
    if experience < floor {
        stats.push((mstat::EXPERIENCE, floor));
    }
    stats.push((mstat::STRENGTH, (row.str_per_lvl.wrapping_mul(diff) / 8).wrapping_add(row.str).max(10)));
    stats.push((mstat::DEXTERITY, (row.dex_per_lvl.wrapping_mul(diff) / 8).wrapping_add(row.dex).max(10)));
    let hp = row.hp_per_lvl.wrapping_mul(0x100).wrapping_mul(diff).wrapping_add(row.hp.wrapping_mul(0x100)).max(0x2800);
    stats.push((mstat::MAXHP, hp));
    stats.push((mstat::HITPOINTS, hp));
    stats.push((mstat::ARMORCLASS, row.def_per_lvl.wrapping_mul(diff).wrapping_add(row.defense).max(0)));
    stats.push((mstat::SECONDARY_MINDAMAGE, (row.dmg_per_lvl.wrapping_mul(diff) / 8).wrapping_add(row.dmg_min).max(0)));
    stats.push((mstat::SECONDARY_MAXDAMAGE, (row.dmg_per_lvl.wrapping_mul(diff) / 8).wrapping_add(row.dmg_max).max(1)));
    stats.push((mstat::TOHIT, row.ar_per_lvl.wrapping_mul(diff).wrapping_add(row.ar).max(0)));
    let resist = (row.resist_per_lvl.wrapping_mul(diff) / 4).wrapping_add(row.resist).max(0);
    for id in [mstat::FIRERESIST, mstat::LIGHTRESIST, mstat::COLDRESIST, mstat::POISONRESIST] {
        stats.push((id, resist));
    }
    // Maximum life excludes equipment until the inventory is attached.
    stats.push((mstat::HPREGEN, (hp / 2000).max(0)));
    let mut skills = Vec::new();
    for k in 0..6 {
        let skill = row.skills[k];
        if skill <= 0 || skill >= skills_count || row.mode[k] as i8 >= 16 {
            break;
        }
        let Some(req) = tables.skill_req(skill) else { continue };
        if level < req {
            continue;
        }
        let value = (((row.lvl_per_lvl[k] as i8 as i32).wrapping_mul(diff)) >> 5).wrapping_add(row.skill_level[k] as i8 as i32).max(0);
        let value = if value >= 0x20 {
            0x20
        } else if value <= 0 {
            continue;
        } else {
            value
        };
        skills.push((skill, value));
    }
    Some(LevelStats { stats, skills })
}

impl Area {
    /// Resolve only the first entry in the owner's pet list, including a listed dead pet.
    fn pet_for_save(&self, owner: UnitId, pet_type: usize) -> Option<&Unit> {
        let summon = &self.st.combat.summon;
        let guid = *summon.pets.get(&owner)?.get(pet_type)?.pets.first()?;
        self.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid && !summon.freed.contains(&u.id))
    }

    /// The golem keeps only the item it successfully equipped. Its summon request can outlive
    /// the item or even the pet itself.
    pub(crate) fn golem_save_data(&mut self, client: usize) -> Option<Vec<u8>> {
        let item = self.golem_save_item(client)?.clone();
        Some(self.st.loot.as_mut()?.golem_item_list(&item))
    }

    pub(crate) fn golem_save_item(&self, client: usize) -> Option<&crate::item::generate::Item> {
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        if !self.st.rules.expansion || !self.st.combat.skill_levels.get(&owner)?.contains_key(&SKILL_IRON_GOLEM) {
            return None;
        }
        let golem = self.pet_for_save(owner, PETTYPE_GOLEM)?;
        if golem.class_id != IRON_GOLEM {
            return None;
        }
        self.st.combat.summon.equipment.get(&golem.id)?.first()
    }

    /// Save the owner's hireling even if dead. Leave the header zeroed without a hireling, pet data
    /// or matching level row.
    pub(crate) fn merc_save_data(&self, client: usize) -> Option<MercSaveData> {
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        let unit = self.pet_for_save(owner, PETTYPE_HIREABLE)?;
        let guid = unit.guid;
        let pet = self.st.combat.merc.pet_data.get(&(owner, guid))?;
        let level = unit.stat(stat::LEVEL);
        let text = self.st.combat.merc.tables.as_ref()?.text(self.st.rules.expansion, pet.kind, level)?;
        Some(MercSaveData {
            guid,
            seed: pet.seed,
            name_index: (pet.name_id as u16).wrapping_sub(text.name_first as u16),
            hireling_id: pet.kind as u16,
            experience: unit.stat(stat::EXPERIENCE) as u32,
            dead: super::summon::check_for_mode_zero_death(&self.st, unit.id),
        })
    }

    pub(crate) fn set_hireling_tables(&mut self, tables: Arc<HirelingTables>) {
        self.st.combat.merc.tables = Some(tables);
    }

    /// Plan the hireling for a player joining `player_act`.
    pub(crate) fn plan_hireling(&self, saved: &SavedHireling, player_act: u8) -> Option<MercLoad> {
        let tables = self.st.combat.merc.tables.as_ref()?;
        let max_level = self.st.rules.experience.max_level(0);
        let hireable_max = self
            .st
            .combat
            .rules
            .as_ref()
            .and_then(|r| r.summon.pet_types.get(PETTYPE_HIREABLE))
            .map_or(0, |row| i32::from(row.basemax));
        let mut plan = plan_load(tables, self.st.rules.expansion, self.st.rules.difficulty, player_act, max_level, hireable_max, saved)?;
        if self.st.rules.native_d2r {
            plan.pet_name_id = plan.name_id;
        }
        Some(plan)
    }

    /// Create the numbered hireling and place it with its owner.
    pub(crate) fn place_loaded_hireling(&mut self, client: usize, plan: &MercLoad, guid: u32, seed: (u32, u32), at: (i32, i32), room: u32) -> Option<UnitId> {
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        let unit = self.with_ctx(|ctx| ctx.load_merc(owner, plan, guid, seed, at, room))?;
        // The join warp marks living hirelings as teleported for the next room update.
        if !plan.dead {
            self.st.teleported.insert(unit);
        }
        if let Some(loot) = self.st.loot.as_mut() {
            if plan.dead {
                loot.set_hireling_placed(guid, false);
            } else {
                loot.inventory(client).hireling = Some(guid);
            }
        }
        Some(unit)
    }

    /// Restore the player's learned base skill levels.
    pub(crate) fn set_learned_skills(&mut self, client: usize, skills: &[(i32, i32)]) {
        let Some(owner) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) else {
            return;
        };
        for &(skill, level) in skills {
            if level > 0 {
                self.st.combat.set_player_skill(owner, skill, level);
            }
        }
    }

    /// Move the saved item to the player and target it with Iron Golem. Town casting requires the
    /// skill's town flag. Return the summoned golem, `None` for a blocked or zero-level cast, or
    /// error 0x17 for a missing skill.
    pub(crate) fn respawn_iron_golem(&mut self, game: &Game, client: usize, item: u32) -> Result<Option<UnitId>, u8> {
        self.sync_players_in(game);
        let Some(owner) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) else {
            return Ok(None);
        };
        let level = skill_level(&self.st, &self.st.units[owner as usize], SKILL_IRON_GOLEM);
        let learned = self.st.combat.skill_levels.get(&owner).is_some_and(|m| m.contains_key(&SKILL_IRON_GOLEM));
        if !learned {
            // Missing Iron Golem skill makes the save invalid.
            self.st.combat.merc.log.push(MercEvent::GolemLoadError { client, code: 0x17 });
            return Err(0x17);
        }
        let pos = self.st.units[owner as usize].pos;
        if let Some(loot) = self.st.loot.as_mut()
            && let Some(index) = loot.find(item)
        {
            loot.items[index].item.pos = pos;
        }
        Ok(self.with_ctx(|ctx| {
            ctx.st.combat.current_skill.insert(owner, SKILL_IRON_GOLEM);
            let row = ctx.skill_row(SKILL_IRON_GOLEM);
            if !row.in_town() && (ctx.u(owner).room.is_none() || ctx.unit_in_town(owner)) {
                // Clear the current skill before requesting movement.
                ctx.st.combat.current_skill.remove(&owner);
                ctx.set_idle_mode_with(owner, pmode::TOWN_NEUTRAL);
                return None;
            }
            if level <= 0 {
                return None;
            }
            let first = ctx.st.units.len();
            ctx.st.combat.summon.item_target.insert(owner, item);
            ctx.spawn_missile_function_at(owner, SKILL_IRON_GOLEM, level);
            ctx.st.combat.summon.item_target.remove(&owner);
            let golem = ctx.st.units[first..].iter_mut().find(|u| u.kind == UNIT_MONSTER)?;
            // Placement runs between frames. Keep the summon new for each client's room
            // update so a room reveal cannot preempt the join broadcast or reset its AI.
            golem.pending_spawn = true;
            Some(golem.id)
        }))
    }
    /// Equip, swap or remove a living hireling's equipment using the player's cursor (0x61).
    pub(crate) fn merc_equip(&mut self, game: &mut Game, client: usize, packet: &[u8]) -> Option<crate::item::pickup::Status> {
        use crate::item::pickup::Status;
        if packet.len() != 3 || !self.st.rules.expansion {
            return Some(Status::BadParams);
        }
        let body_loc = u16::from_le_bytes([packet[1], packet[2]]);
        let (player_unit, before, before_charges) = self.begin_item_op(game, client)?;
        // Reject equipment changes during player trade.
        let in_trade = self
            .st
            .loot
            .as_ref()
            .and_then(|l| l.inventories.iter().find(|i| i.client == client))
            .and_then(|i| i.interact)
            .is_some_and(|(kind, _)| kind == 0);
        if in_trade {
            self.end_item_op(game, client, player_unit, &before, &before_charges);
            return Some(Status::BadParams);
        }
        // Ignore the command during a skill or while the player is dead.
        if self.st.combat.current_skill.contains_key(&player_unit)
            || matches!(self.st.units[player_unit as usize].mode, pmode::DEATH | pmode::DEAD)
        {
            self.end_item_op(game, client, player_unit, &before, &before_charges);
            return Some(Status::Ok);
        }
        // Require a living hireling in a nearby room.
        let merc_guid = self
            .st
            .combat
            .summon
            .pets
            .get(&player_unit)
            .and_then(|list| list.get(PETTYPE_HIREABLE))
            .and_then(|entry| entry.pets.first().copied());
        let merc_unit = merc_guid.and_then(|g| {
            self.st
                .units
                .iter()
                // Include hirelings loaded with the dead flag.
                .find(|u| u.kind == UNIT_MONSTER && u.guid == g && !super::summon::check_for_mode_zero_death(&self.st, u.id))
                .map(|u| u.id)
        });
        let Some(merc_unit) = merc_unit else {
            self.end_item_op(game, client, player_unit, &before, &before_charges);
            return Some(Status::Ok);
        };
        if self.st.units[merc_unit as usize].room.is_none() || self.st.units[player_unit as usize].room.is_none() {
            self.end_item_op(game, client, player_unit, &before, &before_charges);
            return Some(Status::Ok);
        }
        let (merc_guid, merc_class, base_stats, extra_bonuses) = {
            let m = &self.st.units[merc_unit as usize];
            let base = m.base_stats().clone();
            let mut extra = std::collections::BTreeMap::new();
            for id in [mstat::STRENGTH, mstat::DEXTERITY, mstat::LEVEL] {
                let non_item = m.stat(id).wrapping_sub(m.item_stats.get(&(id << 16)).copied().unwrap_or(0));
                let bonus = non_item.wrapping_sub(base.get(&id).copied().unwrap_or(0));
                if bonus != 0 {
                    extra.insert(id, bonus);
                }
            }
            (m.guid, m.class_id, base, extra)
        };
        let expansion = self.st.rules.expansion;
        let refreshing = item_bridge::items_refresh(&self.st, &self.st.units[player_unit as usize]);
        let outcome = self
            .st
            .loot
            .as_mut()?
            .merc_equip_item(client, merc_guid, merc_class, body_loc, &base_stats, &extra_bonuses, expansion);
        // The equipment update links the hireling before the cursor copy links its owner.
        // Clearing the cursor alone sends a direct message and needs no player link.
        if outcome.new_stats.is_some() || outcome.merc_sound.is_some() {
            self.st.link_monster_for_update(game, merc_unit);
        }
        if !refreshing && item_bridge::items_refresh(&self.st, &self.st.units[player_unit as usize]) {
            crate::egress::frame::link_unit(game, client);
        }
        if let Some(new_stats) = outcome.new_stats {
            let before = self.st.units[merc_unit as usize].item_stats.clone();
            sync_hireling_item_events(&mut self.st, merc_unit, &new_stats);
            let flats = self.st.loot.as_ref().map_or([0; 3], |loot| {
                let monster = crate::item::statlist::UnitRef {
                    kind: crate::item::statlist::unit_type::MONSTER,
                    guid: merc_guid,
                    class_id: merc_class,
                };
                let items = loot.hireling_items(merc_guid);
                crate::item::stats::monster_item_stats_and_flats(&loot.data.tables, items, monster, &base_stats).1
            });
            let merc = &mut self.st.units[merc_unit as usize];
            merc.item_stats = new_stats;
            [merc.flat_item_life, merc.flat_item_mana, merc.flat_item_stamina] = flats;
            self.with_game_ctx(Some(game), |ctx| {
                ctx.sync_item_auras(merc_unit, &before);
                // Equip changes the speed of a walk already in progress without restarting it.
                if !ctx.st.rules.native_d2r {
                    ctx.update_anim_speed(merc_unit);
                }
            });
        }
        if let Some(sound) = outcome.merc_sound {
            self.st.ai.sounds.insert(merc_unit, (sound, Some(player_unit)));
        }
        if outcome.schedule_regen {
            let next = game.frame.wrapping_add(1);
            self.with_ctx(|ctx| {
                ctx.remove_kind(merc_unit, EVENT_STAT_REGEN_MERC);
                ctx.set_event_kind(merc_unit, EVENT_STAT_REGEN_MERC, next, 0, 0);
            });
        }
        if outcome.fed_potion.is_some() {
            self.st.units[merc_unit as usize].do_update = true;
        }
        self.end_item_op(game, client, player_unit, &before, &before_charges);
        Some(outcome.status)
    }
}

/// A hireling's equipment changes independently of its owner's. Keep one
/// callback per event and stat layer while the combined bonus is active.
fn sync_hireling_item_events(st: &mut State, unit: UnitId, stats: &BTreeMap<u32, i32>) {
    if !st.rules.native_d2r {
        return item_events::sync_item_events(st, unit, stats);
    }

    // Native hirelings only register layers supplied by an active restricted jewel.
    const GET_HIT: u32 = 201;
    let Some(loot) = st.loot.as_ref() else { return };
    let guid = st.units[unit as usize].guid;
    let mut keys = BTreeSet::new();
    if let Some(merc) = loot.hirelings.iter().find(|h| h.guid == guid) {
        for item in &merc.inventory.items {
            if item.mode != crate::item::generate::mode::EQUIPMENT || !crate::item::stats::usable(item) {
                continue;
            }
            for jewel in item.socketed.iter().filter(|j| loot.data.tables.restricted_filler(j.item_type)) {
                for &(key, _) in jewel.mods.iter().flat_map(|list| &list.stats) {
                    if key >> 16 == GET_HIT && stats.get(&key).is_some_and(|&chance| chance > 0) {
                        keys.insert(key);
                    }
                }
            }
        }
    }
    if let Some(events) = st.combat.sorc.unit_events.get_mut(&unit) {
        events.retain(|e| {
            let key = e.skill as u32;
            e.queue != 2 || e.owner != e.skill || key >> 16 != GET_HIT || stats.get(&key).is_some_and(|&chance| chance > 0)
        });
    }
    for key in keys {
        item_events::register_stat_item_event(st, unit, GET_HIT, key as u16);
    }
}

impl Ctx<'_> {
    /// Recheck slots 1 through 10 until no more items become usable. Rebuild hireling stats
    /// including sockets and set bonuses.
    pub(crate) fn recalc_hireling_inventory(&mut self, unit: UnitId) -> Option<std::collections::BTreeMap<u32, i32>> {
        let u = self.st.units.get(unit as usize)?;
        let (merc_guid, merc_class) = (u.guid, u.class_id);
        let base_stats = u.base_stats().clone();
        let mut extra_bonuses = std::collections::BTreeMap::new();
        for id in [mstat::STRENGTH, mstat::DEXTERITY, mstat::LEVEL] {
            let non_item = u.stat(id).wrapping_sub(u.item_stats.get(&(id << 16)).copied().unwrap_or(0));
            let bonus = non_item.wrapping_sub(base_stats.get(&id).copied().unwrap_or(0));
            if bonus != 0 {
                extra_bonuses.insert(id, bonus);
            }
        }
        let expansion = self.st.rules.expansion;
        let stats = self
            .st
            .loot
            .as_mut()
            .map(|loot| loot.recalc_hireling(merc_guid, merc_class, &base_stats, &extra_bonuses, expansion))
            .unwrap_or_default();
        let before = self.u(unit).item_stats.clone();
        sync_hireling_item_events(self.st, unit, &stats);
        self.um(unit).item_stats = stats.clone();
        self.sync_item_auras(unit, &before);
        Some(stats)
    }

    fn merc_log(&mut self, event: MercEvent) {
        self.st.combat.merc.log.push(event);
    }

    /// Create the hireling, restore pet metadata, experience, level and equipment, then handle death
    /// or placement.
    fn load_merc(&mut self, owner: UnitId, plan: &MercLoad, guid: u32, seed: (u32, u32), at: (i32, i32), room: u32) -> Option<UnitId> {
        if !self.ensure_class(plan.class_id) {
            self.merc_log(MercEvent::Unported { what: "hireling class outside the installed monster tables" });
            return None;
        }
        // Start without a room in Dead or Neutral mode. Placement moves the hireling to its owner.
        let spec = SpawnSpec { guid, x: at.0, y: at.1, seed, room, class: Some(plan.class_id), creation_level: None };
        let monster = push_monster_without_room(self.st, &spec);
        let unit = self.finish_monster_init(monster);
        // Set up the replacement hireling.
        self.st.combat.summon.set_flag(unit, uflag::NOXP | uflag::NOTC, true);
        self.st.combat.merc.mercs.insert(unit);
        // Assign friendly alignment.
        self.st.combat.summon.alignment.insert(unit, ALIGN_GOOD_LIVE);
        if !plan.dead {
            self.create_player_node(owner, unit);
        }
        let expansion = self.st.rules.expansion;
        if plan.recast {
            // Replace the listed hireling. The host already queued 0x81 for each player.
            if !self.kill_pet_on_recast(owner, Some(unit), PETTYPE_HIREABLE) {
                self.merc_log(MercEvent::Unported { what: "KillPetOnRecast refused the loaded hireling" });
            }
            self.st.combat.summon.set_flag(unit, uflag::ISREVIVE, true);
            self.assign_minion_owner(unit, Some(owner), false, false);
            // The override holds the hireling ID, so defer level stats and packets.
            self.init_umods(unit, UMOD_MERC, false);
            let u = self.um(unit);
            for k in [0, 5, 6, 7, 1] {
                u.components[k] = 0;
            }
        }
        // Store the name, ID and seed with the owner's pet entry.
        if self.st.combat.summon.pets.get(&owner).and_then(|l| l.get(PETTYPE_HIREABLE)).is_some_and(|l| l.pets.contains(&guid)) {
            let data = PetData { seed: plan.seed, name_id: u32::from(plan.pet_name_id), kind: i32::from(plan.hireling_id) };
            self.st.combat.merc.pet_data.insert((owner, guid), data);
        }
        let current = self.u(unit).stat(mstat::EXPERIENCE) as u32;
        if current < plan.experience {
            self.um(unit).set(mstat::EXPERIENCE, plan.experience as i32);
        }
        self.um(unit).queue.push(QueuedMsg::MercStat { stat: 0x0D, value: plan.experience });
        let Some(level) = plan.level else {
            // Free the unit if a level row is missing.
            self.free_unit(unit);
            self.merc_log(MercEvent::Freed { unit });
            return None;
        };
        // Apply level stats after the host has queued the owner's 0x27.
        self.um(unit).set(mstat::LEVEL, level);
        let kind = self.st.combat.merc.pet_data.get(&(owner, guid)).map(|d| d.kind);
        let Some(kind) = kind else {
            // The pet GUID must belong to the owner's list.
            self.merc_log(MercEvent::Unported { what: "MercApplyLevelStats without pet data" });
            return Some(unit);
        };
        let max_level = self.st.rules.experience.max_level(0);
        let skills_count = self.st.combat.merc.tables.as_ref().map_or(0, |t| t.skill_req.len() as i32);
        let experience = self.u(unit).stat(mstat::EXPERIENCE);
        let applied = self.st.combat.merc.tables.as_ref().and_then(|t| level_stats(t, expansion, kind, level, experience, max_level, skills_count));
        if let Some(applied) = applied {
            for &(id, value) in &applied.stats {
                self.um(unit).set(id, value);
            }
            // Append missing skills so selection and AI casts can find them.
            for &(skill, value) in &applied.skills {
                super::mon_skill::add_skill(self.st, unit, skill, value);
            }
        }
        let class = plan.class_id;
        self.merc_log(MercEvent::Created { owner, unit, guid, class, level, dead: plan.dead });
        if plan.dead {
            // Mark dead before recalculating equipment so item-granted auras do not activate.
            self.st.combat.summon.merc_dying.insert(unit);
            self.st.combat.summon.set_flag(unit, uflag::ISDEAD, true);
        }
        // In expansion games apply equipped items, sockets and set bonuses before restoring life.
        if expansion {
            self.recalc_hireling_inventory(unit);
        }
        if plan.dead {
            // Keep the listed hireling available for revival. The host already sent the cost
            // and dismissal before placing the owner, so this is not a new death in the room.
            self.remove_kind(unit, EVENT_AI_THINK_MERC);
            self.remove_kind(unit, EVENT_STAT_REGEN_MERC);
            self.remove_kind(unit, super::aura::EVENT_PERIODIC_STATS);
            let u = self.um(unit);
            u.mode = mode::DEAD;
            u.room = None;
            // The first room update still owes the creation alignment delta.
            self.toggle_gfx(unit, crate::monster::live::STATE_ALIGNMENT);
            return Some(unit);
        }
        // Restore a living expansion hireling to full life including equipment bonuses.
        if expansion {
            let max = self.u(unit).stat(mstat::MAXHP);
            self.um(unit).set(mstat::HITPOINTS, max);
        }
        self.send_merc_packets(unit);
        // Restore path and collision at the owner's position before restarting AI.
        attach_monster_path(self.st, unit as usize);
        self.reschedule_think(unit);
        Some(unit)
    }

    /// Hireling attributes report base values, including both damage pairs.
    /// Level, remaining life and the experience counters use current values.
    pub(super) fn send_merc_packets(&mut self, unit: UnitId) {
        let u = self.u(unit);
        let base = |id: u32| {
            let Some(&value) = u.base_stats().get(&id) else { return 0 };
            self.st.loot.as_ref()
                .and_then(|loot| loot.data.tables.stat_costs.get(id as usize))
                .map_or(value, |cost| cost.min_accr_floor(value))
        };
        let sent = [
            (0x0C, u.stat(mstat::LEVEL)),
            (0x00, base(mstat::STRENGTH)),
            (0x02, base(mstat::DEXTERITY)),
            (0x07, base(mstat::MAXHP)),
            (0x06, u.stat(mstat::HITPOINTS)),
            (0x1F, base(mstat::ARMORCLASS)),
            (0x0D, u.stat(mstat::EXPERIENCE)),
            (0x1E, u.stat(mstat::NEXTEXP)),
            (0x15, base(mstat::SECONDARY_MINDAMAGE).wrapping_add(base(mstat::MINDAMAGE))),
            (0x16, base(mstat::SECONDARY_MAXDAMAGE).wrapping_add(base(mstat::MAXDAMAGE))),
            (0x27, base(mstat::FIRERESIST)),
            (0x29, base(mstat::LIGHTRESIST)),
            (0x2B, base(mstat::COLDRESIST)),
            (0x2D, base(mstat::POISONRESIST)),
        ];
        for (stat, value) in sent {
            self.um(unit).queue.push(QueuedMsg::MercStat { stat, value: value as u32 });
        }
    }
}

/// AI and regeneration timer kinds.
const EVENT_AI_THINK_MERC: u8 = crate::monster::live::EVENT_AI_THINK;
const EVENT_STAT_REGEN_MERC: u8 = crate::monster::live::EVENT_STAT_REGEN;

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i32, level: i32, exp_per_lvl: i32) -> HirelingTxt {
        HirelingTxt {
            version: 0,
            id,
            class_id: 271,
            act: 1,
            difficulty: 1,
            level,
            exp_per_lvl,
            hp: 45,
            hp_per_lvl: 9,
            defense: 15,
            def_per_lvl: 8,
            str: 35,
            str_per_lvl: 10,
            dex: 45,
            dex_per_lvl: 18,
            ar: 10,
            ar_per_lvl: 12,
            dmg_min: 1,
            dmg_max: 3,
            dmg_per_lvl: 4,
            resist: 0,
            resist_per_lvl: 4,
            skills: [0; 6],
            name_first: 100,
            name_last: 140,
            ..HirelingTxt::default()
        }
    }

    fn saved(experience: u32, name_index: u16, dead: bool) -> SavedHireling {
        SavedHireling { seed: 0x1234, name_index, hireling_id: 1, experience, dead }
    }

    #[test]
    fn hireling_text_keeps_the_last_row_at_or_below_the_level() {
        let tables = HirelingTables::from_rows(vec![row(1, 3, 100), row(1, 9, 110), row(1, 15, 120), row(2, 1, 90)], vec![]);
        // The first matching row stands even above the level.
        assert_eq!(tables.text(false, 1, 1).map(|r| r.level), Some(3));
        assert_eq!(tables.text(false, 1, 9).map(|r| r.level), Some(9));
        assert_eq!(tables.text(false, 1, 14).map(|r| r.level), Some(9));
        assert_eq!(tables.text(false, 1, 99).map(|r| r.level), Some(15));
        assert_eq!(tables.text(true, 1, 1), None);
        assert_eq!(tables.text(false, 0x100, 1), None);
    }

    #[test]
    fn the_level_walk_stops_below_the_next_level_experience() {
        let tables = HirelingTables::from_rows(vec![row(1, 3, 100), row(1, 9, 110)], vec![]);
        // Level 2 needs (3*2*2)*100 = 1200 at the level 1 row.
        let at = |exp| plan_load(&tables, false, 0, 0, 99, 1, &saved(exp, 5, false)).map(|p| p.level);
        assert_eq!(at(1199), Some(Some(1)));
        assert_eq!(at(1200), Some(Some(2)));
        // Level 3 needs 4*3*3*100 = 3600; level 4 (row 3 still: level 3 <= 3) 5*4*4*100 = 8000.
        assert_eq!(at(7999), Some(Some(3)));
        // The name index adds the row's first name; past the last name it falls back.
        let plan = plan_load(&tables, false, 0, 0, 99, 1, &saved(10, 5, false)).unwrap();
        assert_eq!((plan.name_id, plan.class_id, plan.recast), (105, 271, true));
        let plan = plan_load(&tables, false, 0, 0, 99, 1, &saved(10, 41, false)).unwrap();
        assert_eq!(plan.name_id, 100);
        // An empty record loads nothing; the classic act gate needs the hireling's act.
        assert_eq!(plan_load(&tables, false, 0, 0, 99, 1, &SavedHireling { seed: 0, name_index: 0, hireling_id: 1, experience: 0, dead: false }), None);
        assert_eq!(plan_load(&tables, false, 0, 1, 99, 1, &saved(10, 5, false)), None);
        // Without rows for this act and difficulty, skip pet replacement.
        assert!(!plan_load(&tables, false, 1, 0, 99, 1, &saved(10, 5, false)).unwrap().recast);
    }

    #[test]
    fn level_stats_interpolate_from_the_row() {
        let mut r = row(1, 3, 100);
        r.skills = [10, 20, 0, 0, 0, 0];
        r.skill_level = [1, 5, 0, 0, 0, 0];
        r.lvl_per_lvl = [32, 0x80, 0, 0, 0, 0];
        let tables = HirelingTables::from_rows(vec![r], vec![0; 11].into_iter().chain([30i16; 19]).collect());
        let got = level_stats(&tables, false, 1, 7, 0, 99, 30).unwrap();
        let stat = |id| got.stats.iter().find(|s| s.0 == id).map(|s| s.1);
        // diff 4: str 40/8 + 35, dex 72/8 + 45, hp (9*4 + 45) << 8, ac 32 + 15.
        assert_eq!(stat(mstat::STRENGTH), Some(40));
        assert_eq!(stat(mstat::DEXTERITY), Some(54));
        assert_eq!(stat(mstat::MAXHP), Some(81 << 8));
        assert_eq!(stat(mstat::ARMORCLASS), Some(47));
        assert_eq!(stat(mstat::SECONDARY_MINDAMAGE), Some(3));
        assert_eq!(stat(mstat::SECONDARY_MAXDAMAGE), Some(5));
        assert_eq!(stat(mstat::FIRERESIST), Some(4));
        assert_eq!(stat(mstat::EXPERIENCE), Some(8 * 7 * 7 * 100));
        assert_eq!(stat(mstat::NEXTEXP), Some(9 * 8 * 8 * 100));
        assert_eq!(stat(mstat::HPREGEN), Some((81 << 8) / 2000));
        // Skill 10 (req 0): (32*4 >> 5) + 1 = 5; skill 20 (req 30) stays above level 7.
        assert_eq!(got.skills, vec![(10, 5)]);
    }

    #[test]
    fn pet_params_packet_matches_the_0x81_layout() {
        let p = pet_params_packet(7, 271, 0x11, 0x22, 0x33, 0x44);
        assert_eq!(p, [0x81, 7, 0x0F, 0x01, 0x11, 0, 0, 0, 0x22, 0, 0, 0, 0x33, 0, 0, 0, 0x44, 0, 0, 0]);
    }
}
