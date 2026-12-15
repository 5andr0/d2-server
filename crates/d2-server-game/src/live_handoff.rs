//! Transfer Blood Moor population to the live monster area (`monster/live.rs`).
//!
//! The live area repeats spawn count initialization, appearance selection, hit point and
//! property rolls. Replay the equipment slot draws and use the reserved item seeds
//! and GUIDs. Keep creation order so multi-piece classes extend the same roster.
//!
//! Class rules use MonStats, MonStats2, per-mode AnimData, MonLvl, experience, states and the
//! difficulty's cold divisor.

#![cfg_attr(not(test), allow(dead_code))]

use crate::preset_resources::act1_town::moor_border::room_population::{MONSTER, MoorPopulation, RegionField};
use crate::{
    monster::{
        components::{self, MonsterRegion},
        live::{Rules, SpawnSpec},
        monstats::{MONSTATS_MEMBER, MONSTATS2_MEMBER, MonStatsTable},
        states::{DIFFICULTYLEVELS_MEMBER, ITEMSTATCOST_MEMBER, STATES_MEMBER, StateRules, monster_cold_divisor},
        tables::{
            ANIMDATA_MEMBER, AnimData, EXPERIENCE_MEMBER, ExperienceTable, MONLVL_MEMBER,
            MonClassTable, MonLvlTable, NativeMonFlags,
        },
    },
    preset_resources::{DataSource, monequip::MonEquip, monstats::MonProps, read_table, table_records},
};
use std::io;

/// The game the area runs in: the committed town is Classic Normal over TCP.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LiveGame {
    pub(crate) difficulty: u8,
    pub(crate) expansion: bool,
    pub(crate) multiplayer: bool,
}

/// What `Area::with_classes` takes from a populated Blood Moor.
pub(crate) struct LiveHandoff {
    /// The rules of the first spawned class; `classes` holds the others.
    pub(crate) rules: Rules,
    pub(crate) classes: Vec<Rules>,
    /// The monsters in creation order (presets, leaders and minions alike).
    pub(crate) spawns: Vec<SpawnSpec>,
    pub(crate) region: MonsterRegion,
}

/// Initial region roster in the live area's field layout.
pub(crate) fn live_region(roster: &[RegionField]) -> MonsterRegion {
    MonsterRegion {
        fields: roster
            .iter()
            .map(|field| components::RegionField {
                class_id: field.class as u16,
                rarity: field.rarity as u8,
                count: field.packs as u8,
                variants: field.components.map(|set| set.map(|v| v as u8)),
            })
            .collect(),
    }
}

/// Preserve each monster's GUID, position and initial seed words. Use the room containing the
/// spawn, falling back to the creation room.
pub(crate) fn live_spawns(population: &MoorPopulation<'_>) -> Vec<SpawnSpec> {
    population
        .units
        .iter()
        .filter(|unit| unit.kind == MONSTER)
        .map(|unit| {
            let room = unit.monster.as_ref().and_then(|m| m.containing).unwrap_or(unit.room);
            SpawnSpec {
                guid: unit.guid as u32,
                x: unit.position[0],
                y: unit.position[1],
                seed: unit.initial_seed.words(),
                room: room as u32,
                class: Some(unit.class),
                creation_level: unit.monster.as_ref().map(|m| m.creation_level),
            }
        })
        .collect()
}

/// The live area inputs for a populated Blood Moor.
pub(crate) fn hand_off(population: &MoorPopulation<'_>, archives: &mut DataSource, game: LiveGame) -> io::Result<LiveHandoff> {
    let spawns = live_spawns(population);
    let mut classes: Vec<i32> = Vec::new();
    for spawn in &spawns {
        let class = spawn.class.expect("population spawns name their class");
        if !classes.contains(&class) {
            classes.push(class);
        }
    }
    let tables = ClassTables::read(archives)?;
    let mut rules = classes.iter().map(|&class| tables.rules(class, game)).collect::<io::Result<Vec<_>>>()?;
    if rules.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Blood Moor population without monsters"));
    }
    let primary = rules.remove(0);
    Ok(LiveHandoff { rules: primary, classes: rules, spawns, region: live_region(&population.roster) })
}

/// The installed tables the live rules read.
pub(crate) struct ClassTables {
    native_d2r: bool,
    monstats: Vec<u8>,
    native_flags: Option<Vec<NativeMonFlags>>,
    monstats2: Vec<u8>,
    monprops: Vec<std::sync::Arc<MonProps>>,
    pub(crate) equipment: MonEquip,
    shield_codes: Vec<bool>,
    anim: AnimData,
    monlvl: MonLvlTable,
    experience: ExperienceTable,
    states: Vec<u8>,
    itemstatcost: Vec<u8>,
    difficultylevels: Vec<u8>,
}

impl ClassTables {
    pub(crate) fn read(archives: &mut DataSource) -> io::Result<Self> {
        let native_d2r = archives.is_native_d2r();
        let monprops = MonProps::read(archives)?;
        let equipment = MonEquip::read(archives)?;
        let compcode = read_table(archives, r"data\global\excel\compcode.bin")?;
        let (_, codes) = table_records(&compcode.bytes, "compcode.bin", 4)?;
        let shield_codes = codes.as_chunks::<4>().0.iter().map(|&code| equipment.is_shield_component(u32::from_le_bytes(code))).collect();
        let roster = crate::player_classes::PlayerClasses::for_source(archives);
        let monstats = read_table(archives, MONSTATS_MEMBER)?.bytes;
        let native_flags = if native_d2r {
            let extension = read_table(archives, r"data\global\excel\monstats_ext.bin")?;
            Some(MonClassTable::native_flags(&monstats, &extension.bytes)?)
        } else {
            None
        };
        let mut bytes = |name: &str| read_table(archives, name).map(|member| member.bytes);
        Ok(Self {
            native_d2r,
            monstats,
            native_flags,
            monstats2: bytes(MONSTATS2_MEMBER)?,
            monprops,
            equipment,
            shield_codes,
            anim: AnimData::parse_for(&bytes(ANIMDATA_MEMBER)?, roster)?,
            monlvl: MonLvlTable::parse(&bytes(MONLVL_MEMBER)?)?,
            experience: ExperienceTable::parse_for(&bytes(EXPERIENCE_MEMBER)?, roster)?,
            states: bytes(STATES_MEMBER)?,
            itemstatcost: bytes(ITEMSTATCOST_MEMBER)?,
            difficultylevels: bytes(DIFFICULTYLEVELS_MEMBER)?,
        })
    }

    /// Resolve class animations with a per-mode default fallback and use hand-to-hand `A1`
    /// records for players.
    pub(crate) fn rules(&self, class_id: i32, game: LiveGame) -> io::Result<Rules> {
        let missing = || io::Error::new(io::ErrorKind::InvalidData, format!("monster class {class_id} missing from MonStats"));
        let classes = MonClassTable::parse_with_props(&self.monstats, &self.monstats2, &self.anim, &self.monprops, &self.shield_codes)?;
        let mut class = classes.class(class_id).ok_or_else(missing)?.clone();
        if class.base_id == 0 {
            // Act II skeletons use a fixed shield palette in the same variant slots.
            class.act2_skeleton_shields = [[0; 4], *b"buc ", *b"lrg ", *b"kit ", *b"sml "]
                .map(|code| self.equipment.is_shield_component(u32::from_le_bytes(code)));
        }
        if let Some(flags) = &self.native_flags {
            let row = &flags[class_id as usize];
            class.cannot_desecrate = row.cannot_desecrate;
            class.cannot_herald = row.cannot_herald;
            class.no_prevent_monster_heal = row.no_prevent_monster_heal;
        }
        class.equipment = self.equipment.for_class(class_id);
        let ai = MonStatsTable::parse(&self.monstats, &self.monstats2)?.ai(class_id).ok_or_else(missing)?.clone();
        let monlvl = (0..self.monlvl.len()).filter_map(|level| self.monlvl.row(level).copied()).collect();
        let monster_anims = self.anim.monster_records(&class);
        let player_attack = self.anim.roster.tokens().iter().map(|class| self.anim.record_or_default(&format!("{class}A1HTH"))).collect();
        Ok(Rules {
            native_d2r: self.native_d2r,
            difficulty: game.difficulty,
            expansion: game.expansion,
            multiplayer: game.multiplayer,
            class,
            ai,
            monlvl,
            experience: self.experience.clone(),
            monster_anims,
            player_attack,
            states: StateRules::parse(&self.states, &self.itemstatcost)?,
            cold_divisor: monster_cold_divisor(&self.difficultylevels, game.difficulty)?,
        })
    }

    /// Supply `Area::set_monstats` with full AI rows and spawn footprints for random placement
    /// and pet relocation.
    pub(crate) fn spawn_tables(&self) -> io::Result<(MonStatsTable, std::collections::BTreeMap<i32, crate::monster::live::ai_view::SpawnRow>)> {
        let table = MonStatsTable::parse(&self.monstats, &self.monstats2)?;
        let classes = MonClassTable::parse(&self.monstats, &self.monstats2, &self.anim)?;
        let rows = (0..table.len() as i32)
            .filter_map(|id| {
                classes.class(id).map(|k| {
                    (id, crate::monster::live::ai_view::SpawnRow { size_x: k.size_x, spawn_col: k.spawn_col.unwrap_or(0) })
                })
            })
            .collect();
        Ok((table, rows))
    }

    /// Component counts for every monster class (`monstats2` offset `0x15..0x25`), used by host-side
    /// `0xAC` `AssignNpc` bitstream decoding and re-encoding for subscribed mods.
    pub(crate) fn component_counts(&self) -> io::Result<std::collections::HashMap<u16, [u8; 16]>> {
        let table = MonStatsTable::parse(&self.monstats, &self.monstats2)?;
        let classes = MonClassTable::parse(&self.monstats, &self.monstats2, &self.anim)?;
        let mut out = std::collections::HashMap::with_capacity(table.len());
        for id in 0..table.len() as i32 {
            if let Some(k) = classes.class(id)
                && let Ok(cid) = u16::try_from(id)
            {
                out.insert(cid, k.components.counts);
            }
        }
        Ok(out)
    }
}
