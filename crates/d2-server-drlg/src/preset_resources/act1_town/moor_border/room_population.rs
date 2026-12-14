//! Populate active rooms in act-list order. Each dirty pass checks for wanderers, then places
//! preset units, objects and monsters once per new room. Rooms prepended during the pass wait until
//! the next pass. Logical rooms split monster placement by coordinate region.
//!
//! With [`MoorPopulation::with_town`], town rooms precede the outdoor rooms in world order. Both
//! levels share the region seed and use allocated neighbors for collision checks. Without town,
//! probes outside the Blood Moor return no room and increment `foreign_probes`.
//!
//! Keep unit creation order, collision changes and random draws together. Preset NPCs inherit DS1
//! paths. Record quest, AI and modifier effects for the live world to apply in order.

use super::{
    drlg_logic::{CoordEntry, CoordList},
    room_tiles::{ActiveRoom, MoorRoomTiles, MoorTileStage},
    unsupported,
};
use crate::{
    path::{
        COLLIDE_MONSTER, COLLIDE_PET, COLLIDE_UNIT_RELATED, PATTERN_BIG_PET, PATTERN_BIG_UNIT,
        PATTERN_SMALL_NO_PRESENCE, PATTERN_SMALL_PET, PATTERN_SMALL_UNIT, interact_size,
    },
    preset_resources::{
        DataSource, compiled_rows, monequip::{InitEquipment, MonEquip, ReservedItem, Row as EquipRow},
        monstats::{MonProps, init_difficulty, spawn_clearance}, read_table, word,
    },
    seed::{Seed, streams::GameStream},
};
use super::populate_fns::{self, LevelObjectRng, PopulateHost, PopulateObject};
use crate::live_coords::LiveCoords;
use crate::shared::Shared;
use crate::umod_init::{self as umod, UmodInit};
use crate::free_coords::{FieldPath, FreeCells, get_free_coordinates_in};
use std::{collections::BTreeMap, io, sync::Arc};

const TOWN: usize = 1;

/// Group matching flag and group number for spawn types 0 through 13.
pub const SPAWN_GROUPS: [(bool, u8); 14] =
    [(true, 0), (false, 0), (false, 0), (false, 0), (false, 0), (true, 1), (false, 1), (false, 1), (false, 1), (false, 1), (false, 2), (false, 3), (false, 4), (false, 5)];

const LEVELS_MEMBER: &str = r"data\global\excel\levels.bin";
const MONSTATS_MEMBER: &str = r"data\global\excel\monstats.bin";
const MONSTATS2_MEMBER: &str = r"data\global\excel\monstats2.bin";
const OBJECTS_MEMBER: &str = r"data\global\excel\objects.bin";
const OBJGROUP_MEMBER: &str = r"data\global\excel\objgroup.bin";
const SHRINES_MEMBER: &str = r"data\global\excel\shrines.bin";
const MONUMOD_MEMBER: &str = r"data\global\excel\monumod.bin";
const MONTYPE_MEMBER: &str = r"data\global\excel\montype.bin";
const SUPER_UNIQUES_MEMBER: &str = r"data\global\excel\superuniques.bin";
const SUPER_UNIQUES_RECORD_SIZE: usize = 0x34;
const LEVELS_RECORD_SIZE: usize = 0x220;
const MONSTATS_RECORD_SIZE: usize = 0x1a8;
const MONSTATS2_RECORD_SIZE: usize = 0x134;
const OBJECTS_RECORD_SIZE: usize = 0x1c0;
const OBJGROUP_RECORD_SIZE: usize = 0x34;
const SHRINES_RECORD_SIZE: usize = 0xb8;
const MONUMOD_RECORD_SIZE: usize = 0x20;
const MONTYPE_RECORD_SIZE: usize = 0xc;
/// Monster type bits set during population.
pub(crate) const MONTYPE_BIT0: u16 = 1;
pub const MONTYPE_SUPERUNIQUE: u16 = 2;
pub const MONTYPE_CHAMPION: u16 = 4;
pub const MONTYPE_UNIQUE: u16 = 8;
pub(crate) const MONTYPE_MINION: u16 = 0x10;
/// Aura Enchanted modifier ID.
const AURA_ENCHANTED: u8 = 0x1E;
/// Skill 1 mode for monsters released by objects.
const MODE_SKILL1: i32 = 8;
/// Neutral monster animation mode.
const MODE_NEUTRAL: i32 = 1;
const MODE_DEAD: i32 = 12;
/// Default trap monster excluded in Act I.
const TRAP_SKELETON_CLASS: i32 = 0xea;

/// Collision result for a cell outside all available rooms.
const NO_ROOM: u16 = 0x27;
/// Unit kinds used during population.
pub const MONSTER: i32 = 1;
pub const OBJECT: i32 = 2;
pub const WARP: i32 = 5;
/// Flies placed on a corpse.
const FLIES: i32 = 0x67;
/// The MonStats row of the Diablo Clone (`diabloclone`).
pub const DIABLO_CLONE: i32 = 333;
/// The Rescue on Mount Arreat prison door.
pub const PRISON_DOOR: i32 = 0x1b2;
/// Barricade door classes and the objects that block their full width until destroyed.
pub const BARRICADE_PAIRS: [(i32, i32); 2] = [(0x1b0, 0x23b), (0x1b1, 0x23c)];

fn i16_at(row: &[u8], offset: usize) -> i32 {
    i32::from(i16::from_le_bytes([row[offset], row[offset + 1]]))
}

fn i32_at(row: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(word(row, offset))
}

/// Fields from a levels.bin row across all three difficulties.
struct LevelRow {
    warp_dist: i32,
    /// Chests use Normal `MonLvl[0]` (0x10) on every difficulty.
    monster_level: i32,
    /// Normal `MonLvlEx[0]` (0x16) for base monster selection.
    monster_level_ex: i32,
    /// `MonLvl[3]` (0x10) and `MonLvlEx[3]` (0x16) by difficulty.
    monster_levels: [[i32; 3]; 2],
    /// Leading nonnegative `mon` entries counted at load time.
    valid_mon_count: usize,
    /// Leading nonnegative `nmon` entries counted at load time.
    valid_nmon_count: usize,
    /// `MonDen[3]` (0x1c) by difficulty.
    density: [i32; 3],
    /// `MonUMin[3]` (0x28) by difficulty.
    boss_min: [i32; 3],
    /// `MonUMax[3]` (0x2b) by difficulty.
    boss_max: [i32; 3],
    wander: bool,
    mon_spc_walk: u8,
    ranged: u8,
    monster_count: i32,
    /// `mon[25]` (0x36, Normal).
    monsters: [i32; 25],
    /// `nmon[25]` (0x68, Nightmare and Hell).
    nmonsters: [i32; 25],
    /// Valid unique monster count (0x35) and `umon` entries (0x9A).
    umon_count: i8,
    umon: [i32; 25],
    object_groups: [u8; 8],
    object_chances: [u8; 8],
    themes: i32,
    /// `Quest` (0x30): the level's monster region keeps its spawn count on alignment changes.
    quest: bool,
}

impl LevelRow {
    fn parse(row: &[u8]) -> Self {
        let umon: [i32; 25] = std::array::from_fn(|k| i16_at(row, 0x9a + 2 * k));
        let monsters: [i32; 25] = std::array::from_fn(|k| i16_at(row, 0x36 + 2 * k));
        let nmonsters: [i32; 25] = std::array::from_fn(|k| i16_at(row, 0x68 + 2 * k));
        Self {
            warp_dist: i32_at(row, 0xc),
            monster_level: i16_at(row, 0x10),
            monster_level_ex: i16_at(row, 0x16),
            monster_levels: [std::array::from_fn(|k| i16_at(row, 0x10 + 2 * k)), std::array::from_fn(|k| i16_at(row, 0x16 + 2 * k))],
            valid_mon_count: monsters.iter().take_while(|&&c| c >= 0).count(),
            valid_nmon_count: nmonsters.iter().take_while(|&&c| c >= 0).count(),
            density: std::array::from_fn(|k| i32_at(row, 0x1c + 4 * k)),
            boss_min: std::array::from_fn(|k| i32::from(row[0x28 + k])),
            boss_max: std::array::from_fn(|k| i32::from(row[0x2b + k])),
            wander: row[0x2e] != 0,
            mon_spc_walk: row[0x2f],
            ranged: row[0x31],
            monster_count: i32::from(row[0x32]),
            monsters,
            nmonsters,
            // Count only the leading nonnegative unique monster entries.
            umon_count: umon.iter().take_while(|&&c| c >= 0).count() as i8,
            umon,
            object_groups: row[0xe5..0xed].try_into().unwrap(),
            object_chances: row[0xed..0xf5].try_into().unwrap(),
            themes: i32_at(row, 0x210),
            quest: row[0x30] != 0,
        }
    }
}

#[derive(Clone)]
struct MonsterRow {
    base: i32,
    mon_props: Option<std::sync::Arc<MonProps>>,
    flags: [u8; 4],
    spawn: i32,
    minions: [i32; 2],
    party: [i32; 2],
    rarity: i32,
    group: [i32; 2],
    sparse: i32,
    size_x: i32,
    spawn_collision: u8,
    components: [i32; 16],
    frames: u8,
    pieces: u8,
    /// MonStats2 `restore` policy for dead or inactive monsters.
    restore: u8,
    /// MonStats2 `objCol` enables a separate collision object.
    obj_col: bool,
    /// MonStats2 `deadCol` (flag dword bit 19).
    dead_col: bool,
    /// MonStats `MonType` (0x1C).
    mon_type: i32,
    /// MonStats `NextInClass` (0x04), difficulty levels (0xAA) and chain length (0x4A), counted from
    /// `BaseId` at load time.
    next_in_class: i32,
    level: [i32; 3],
    max_chain: u32,
    /// MonStats2 `critter` (flag dword bit 13).
    critter: bool,
    /// MonStats2 `mDT` mode bits (0xF0).
    mode_bits: [u8; 2],
    /// MonStats `Align` (0x4C).
    align: u8,
}

#[derive(Clone)]
pub(crate) struct ObjectRow {
    size: [i32; 2],
    pub(super) init: u8,
    populate: u8,
    gore: u8,
    pub(crate) sub_class: u8,
    lockable: bool,
    pre_operate: bool,
    has_collision: [u8; 8],
    door: bool,
    block_visibility: bool,
    block_missiles: bool,
    parm0: i32,
    parm2: i32,
    selectable: [u8; 8],
    /// Inactive object handling uses `Restore`, `RestoreVirgins`, `CycleAnim` and `Mode`.
    restore: bool,
    restore_virgins: bool,
    cycle_anim: [u8; 8],
    modes: [u8; 8],
    opened_speed_variance: i32,
    /// Animation lengths in 24.8 fixed point, indexed by object mode.
    pub(crate) frame_cnt: [u32; 8],
    frame_delta: [u16; 8],
    operate: u8,
    parm: [i32; 8],
    is_attackable: bool,
    monster_ok: bool,
    operate_range: u8,
    shrine_function: u8,
    damage: u8,
    /// `XSpace`, `YSpace` (0x162, 0x163) and `Orientation` (0x13c), read by populate
    /// functions 2, 4 and 5.
    space: [i32; 2],
    orientation: u8,
}

impl ObjectRow {
    /// Derive the collision mask from door, visibility, missile and subclass flags.
    fn collision_type(&self) -> u16 {
        if self.door {
            if self.block_visibility {
                0x806
            } else if self.block_missiles {
                0x804
            } else {
                0x400
            }
        } else if self.sub_class & 4 != 0 {
            0x8000
        } else if self.block_missiles {
            0x404
        } else {
            0x400
        }
    }
}

/// One 0x20-byte monumod.bin row.
#[derive(Clone)]
struct UmodRow {
    version: i32,
    enabled: bool,
    xfer: bool,
    champion: bool,
    fpick: u8,
    exclude: [i32; 2],
    cpick: [i32; 3],
    upick: [i32; 3],
    constants: i32,
}

struct ObjectGroup {
    ids: [u32; 8],
    density: [u8; 8],
    chance: [u8; 8],
}

/// The installed tables population reads.
pub struct PopulationTables {
    native_d2r: bool,
    /// Every levels.bin row, by level id.
    levels: Vec<LevelRow>,
    monsters: Vec<MonsterRow>,
    equipment: MonEquip,
    objects: Vec<ObjectRow>,
    groups: Vec<ObjectGroup>,
    /// Shrine pools by effect class in table order.
    shrine_pools: [Vec<usize>; 5],
    shrine_levels: Vec<u32>,
    shrine_rows: Vec<ShrineRow>,
    umods: Vec<UmodRow>,
    /// montype.bin `equiv1..3` by type.
    mon_types: Vec<[i32; 3]>,
    /// Superunique rows in table order.
    super_uniques: Vec<SuperUniqueRow>,
}

/// Superunique spawn fields in superuniques.bin (`Class` 0x04, `hcIdx` 0x08, `Mod` 0x0C, `MinGrp`
/// 0x1C, `MaxGrp` 0x20, `AutoPos` 0x24, `Stacks` 0x26).
#[derive(Clone)]
struct SuperUniqueRow {
    class: i32,
    hc_idx: i32,
    mods: [i32; 3],
    group: [i32; 2],
    auto_pos: bool,
    stacks: bool,
}

/// Shrine activation fields in shrines.bin (code 0x00, arguments 0x04 and 0x08, duration 0x0C and
/// reset time in minutes 0x10).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShrineRow {
    pub code: u8,
    pub arg0: i32,
    pub arg1: i32,
    pub duration: i32,
    pub reset_minutes: u8,
}

impl PopulationTables {
    pub fn read(archives: &mut DataSource) -> io::Result<Self> {
        let levels = read_table(archives, LEVELS_MEMBER)?;
        let rows = compiled_rows::<LEVELS_RECORD_SIZE>(&levels.bytes, LEVELS_MEMBER)?;
        if rows.len() <= TOWN {
            return Err(unsupported("levels.bin has no Rogue Encampment row"));
        }
        let levels = rows.iter().map(|row| LevelRow::parse(row)).collect();
        let stats = read_table(archives, MONSTATS_MEMBER)?;
        let stats = compiled_rows::<MONSTATS_RECORD_SIZE>(&stats.bytes, MONSTATS_MEMBER)?;
        let stats2 = read_table(archives, MONSTATS2_MEMBER)?;
        let stats2 = compiled_rows::<MONSTATS2_RECORD_SIZE>(&stats2.bytes, MONSTATS2_MEMBER)?;
        let props = MonProps::read(archives)?;
        let monsters = stats
            .iter()
            .map(|b| {
                let index = i16_at(b, 0x18);
                let b2 = usize::try_from(index)
                    .ok()
                    .and_then(|index| stats2.get(index))
                    .ok_or_else(|| unsupported("monstats row without a monstats2 row"))?;
                Ok(MonsterRow {
                    base: i16_at(b, 2),
                    mon_props: MonProps::for_class(b, &props),
                    flags: b[0xc..0x10].try_into().unwrap(),
                    spawn: i16_at(b, 0x20),
                    minions: [i16_at(b, 0x26), i16_at(b, 0x28)],
                    party: [i32::from(b[0x2c]), i32::from(b[0x2d])],
                    rarity: i32::from(b[0x2e]),
                    group: [i32::from(b[0x2f]), i32::from(b[0x30])],
                    sparse: i32::from(b[0x31]),
                    size_x: i32::from(b2[8]),
                    spawn_collision: b2[10],
                    components: std::array::from_fn(|k| i32::from(b2[0x15 + k])),
                    frames: b2[0x25],
                    pieces: b2[0xec],
                    restore: b2[0x130],
                    obj_col: i32_at(b2, 4) as u32 & (1 << 18) != 0,
                    dead_col: i32_at(b2, 4) as u32 & (1 << 19) != 0,
                    mon_type: i16_at(b, 0x1c),
                    next_in_class: i16_at(b, 4),
                    level: std::array::from_fn(|d| i16_at(b, 0xaa + 2 * d)),
                    max_chain: 0,
                    critter: i32_at(b2, 4) as u32 & (1 << 13) != 0,
                    mode_bits: [b2[0xf0], b2[0xf1]],
                    align: b[0x4c],
                })
            })
            .collect::<io::Result<Vec<MonsterRow>>>()?;
        let mut monsters = monsters;
        // Count the chain from BaseId until a self-link, negative link or 256 entries.
        for index in 0..monsters.len() {
            let mut node = monsters[index].base;
            let mut count = 0u32;
            loop {
                let next = usize::try_from(node).ok().and_then(|n| monsters.get(n)).map_or(-1, |m| m.next_in_class);
                count += 1;
                if node == next || count > 0xff || next < 0 {
                    break;
                }
                node = next;
            }
            monsters[index].max_chain = count & 0xff;
        }
        let objects = read_table(archives, OBJECTS_MEMBER)?;
        let objects = compiled_rows::<OBJECTS_RECORD_SIZE>(&objects.bytes, OBJECTS_MEMBER)?
            .iter()
            .map(|x| ObjectRow {
                size: [i32_at(x, 0xd0), i32_at(x, 0xd4)],
                init: x[0x1b1],
                populate: x[0x1b2],
                gore: x[0x172],
                sub_class: x[0x167],
                lockable: x[0x171] != 0,
                pre_operate: x[0x13d] != 0,
                has_collision: x[0x120..0x128].try_into().unwrap(),
                door: x[0x13a] != 0,
                block_visibility: x[0x13b] != 0,
                block_missiles: x[0x1b6] != 0,
                parm0: i32_at(x, 0x178),
                parm2: i32_at(x, 0x180),
                selectable: x[0xc4..0xcc].try_into().unwrap(),
                restore: x[0x173] != 0,
                restore_virgins: x[0x174] != 0,
                cycle_anim: x[0x108..0x110].try_into().unwrap(),
                modes: x[0x13f..0x147].try_into().unwrap(),
                opened_speed_variance: if x[0x175] == 0 { i16_at(x, 0xfc) >> 3 } else { 0 },
                // Compiled rows store whole frames. Timers consume fixed-point lengths.
                frame_cnt: std::array::from_fn(|k| (i32_at(x, 0xd8 + 4 * k) as u32) << 8),
                frame_delta: std::array::from_fn(|k| i16_at(x, 0xf8 + 2 * k) as u16),
                operate: x[0x1b3],
                parm: std::array::from_fn(|k| i32_at(x, 0x178 + 4 * k)),
                is_attackable: x[0x128] != 0,
                monster_ok: x[0x16d] != 0,
                operate_range: x[0x16e],
                shrine_function: x[0x16f],
                damage: x[0x19c],
                space: [i32::from(x[0x162]), i32::from(x[0x163])],
                orientation: x[0x13c],
            })
            .collect();
        let groups = read_table(archives, OBJGROUP_MEMBER)?;
        let groups = compiled_rows::<OBJGROUP_RECORD_SIZE>(&groups.bytes, OBJGROUP_MEMBER)?
            .iter()
            .map(|g| ObjectGroup {
                ids: std::array::from_fn(|k| u32::from_le_bytes(word(g, 4 * k))),
                density: g[0x20..0x28].try_into().unwrap(),
                chance: g[0x28..0x30].try_into().unwrap(),
            })
            .collect();
        let shrines = read_table(archives, SHRINES_MEMBER)?;
        let shrines = compiled_rows::<SHRINES_RECORD_SIZE>(&shrines.bytes, SHRINES_MEMBER)?;
        let mut shrine_pools: [Vec<usize>; 5] = Default::default();
        for (index, shrine) in shrines.iter().enumerate() {
            let pool = shrine_pools
                .get_mut(usize::from(shrine[0xb2]))
                .ok_or_else(|| unsupported("shrine effect class outside the pools"))?;
            pool.push(index);
        }
        let shrine_levels = shrines
            .iter()
            .map(|s| u32::from_le_bytes(word(s, 0xb4)))
            .collect();
        let shrine_rows = shrines
            .iter()
            .map(|s| ShrineRow { code: s[0], arg0: i32_at(s, 4), arg1: i32_at(s, 8), duration: i32_at(s, 0xc), reset_minutes: s[0x10] })
            .collect();
        let umods = read_table(archives, MONUMOD_MEMBER)?;
        let umods = compiled_rows::<MONUMOD_RECORD_SIZE>(&umods.bytes, MONUMOD_MEMBER)?
            .iter()
            .map(|u| UmodRow {
                version: i16_at(u, 4),
                enabled: u[6] != 0,
                xfer: u[7] != 0,
                champion: u[8] != 0,
                fpick: u[9],
                exclude: [i16_at(u, 0xa), i16_at(u, 0xc)],
                cpick: std::array::from_fn(|k| i16_at(u, 0xe + 2 * k)),
                upick: std::array::from_fn(|k| i16_at(u, 0x14 + 2 * k)),
                constants: i32_at(u, 0x1c),
            })
            .collect();
        let mon_types = read_table(archives, MONTYPE_MEMBER)?;
        let mon_types = compiled_rows::<MONTYPE_RECORD_SIZE>(&mon_types.bytes, MONTYPE_MEMBER)?
            .iter()
            .map(|t| [i16_at(t, 2), i16_at(t, 4), i16_at(t, 6)])
            .collect();
        let super_uniques = read_table(archives, SUPER_UNIQUES_MEMBER)?;
        let super_uniques = compiled_rows::<SUPER_UNIQUES_RECORD_SIZE>(&super_uniques.bytes, SUPER_UNIQUES_MEMBER)?
            .iter()
            .map(|u| SuperUniqueRow {
                class: i32_at(u, 4),
                hc_idx: i32_at(u, 8),
                mods: std::array::from_fn(|k| i32_at(u, 0xc + 4 * k)),
                group: [i32_at(u, 0x1c), i32_at(u, 0x20)],
                auto_pos: u[0x24] != 0,
                stacks: u[0x26] != 0,
            })
            .collect();
        Ok(Self {
            native_d2r: archives.is_native_d2r(),
            levels,
            monsters,
            equipment: MonEquip::read(archives)?,
            objects,
            groups,
            shrine_pools,
            shrine_levels,
            shrine_rows,
            umods,
            mon_types,
            super_uniques,
        })
    }

    fn monster(&self, class: i32) -> io::Result<&MonsterRow> {
        usize::try_from(class)
            .ok()
            .and_then(|class| self.monsters.get(class))
            .ok_or_else(|| unsupported(format!("monster class {class} outside monstats.bin")))
    }

    /// Prefer the level's `mon` entry for this base class. Otherwise follow `NextInClass` up to the
    /// chain length while the next level stays within `MonLvlEx + 1`.
    fn level_monster(&self, level: i32, class: i32) -> i32 {
        let Some(row) = usize::try_from(level).ok().and_then(|l| self.levels.get(l)) else {
            return class;
        };
        if row.valid_mon_count == 0 {
            return class;
        }
        let base_of = |id: i32| self.monster(id).map_or(id, |m| m.base);
        let base = base_of(class);
        let Ok(base_row) = self.monster(base) else {
            return class;
        };
        for &id in &row.monsters[..row.valid_mon_count] {
            if base_of(id) == base {
                return id;
            }
        }
        let mut class = class;
        let mut next = base_row.next_in_class;
        let steps = self.monster(class).map_or(0, |m| m.max_chain);
        for _ in 0..steps {
            let Ok(next_row) = self.monster(next) else {
                return class;
            };
            if next_row.level[0] > row.monster_level_ex + 1 {
                return class;
            }
            class = next;
            next = next_row.next_in_class;
        }
        class
    }

    /// Test the MonStats2 `mDT` bit for a mode.
    fn mode_flag(&self, class: i32, bit: usize) -> bool {
        self.monster(class).is_ok_and(|row| row.mode_bits.get(bit >> 3).is_some_and(|b| b & (1 << (bit & 7)) != 0))
    }

    /// Search `equiv1..3` depth first for `check`. Visit the second link only after a positive
    /// first link and the third only after a nonzero second link.
    fn nested_mon_type(&self, start: i32, check: i32) -> bool {
        let size = self.mon_types.len() as i32;
        if check <= 0 || start <= 0 || start >= size {
            return false;
        }
        let mut stack = vec![start];
        while let Some(t) = stack.pop() {
            if t == check {
                return true;
            }
            if t >= size || stack.len() > 0x7c {
                return false;
            }
            let [e1, e2, e3] = self.mon_types[t as usize];
            if e1 > 0 {
                stack.push(e1);
                if e2 != 0 {
                    stack.push(e2);
                    if e3 != 0 {
                        stack.push(e3);
                    }
                }
            }
        }
        false
    }

    /// Test the nested monster type matrix at row `flag` and column `MonType`.
    fn mon_type_has(&self, class: i32, flag: i32) -> bool {
        let size = self.mon_types.len() as i32;
        let Ok(row) = self.monster(class) else {
            return false;
        };
        (0..size).contains(&row.mon_type) && (0..size).contains(&flag) && self.nested_mon_type(flag, row.mon_type)
    }

    /// Check availability, excluded monster types and mode restrictions before rolling a modifier.
    fn can_apply_umod(&self, umod: &UmodRow, class: i32, expansion: bool) -> bool {
        if !umod.enabled || (!expansion && umod.version as u16 >= 100) {
            return false;
        }
        for &exclude in &umod.exclude {
            if exclude <= 0 {
                break;
            }
            if self.mon_type_has(class, exclude) {
                return false;
            }
        }
        match umod.fpick {
            1 => self.mode_flag(class, 4),
            2 => self.monster(class).map_or(true, |row| row.flags[0] & 2 == 0 && row.flags[2] & 2 == 0),
            3 => self.mode_flag(class, 2),
            _ => true,
        }
    }

    /// Count active slots up to the first zero. An eligible champion roll below row zero's
    /// threshold selects a champion modifier and returns true. Otherwise roll one plus difficulty
    /// ordinary modifiers on the unit seed, including the draw bounded by one. Stop on zero or when
    /// all nine slots are full. Exclude each selection from subsequent draws.
    pub fn roll_and_assign_umods(&self, seed: &mut Seed, class: i32, difficulty: u8, expansion: bool, umods: &mut [u8; 9], champion: bool) -> bool {
        if difficulty >= 3 {
            return false;
        }
        let active = umods.iter().position(|&u| u == 0).unwrap_or(9);
        if active >= 8 {
            return false;
        }
        let threshold = self.umods.first().map_or(0, |u| u.constants);
        if champion && (seed.draw_below(100) as i32) < threshold {
            let id = self.pick_umod(seed, class, difficulty, expansion, true, &[]);
            if let Some(slot) = umods.iter().position(|&u| u == 0) {
                umods[slot] = id as u8;
            }
            return true;
        }
        let roll = seed.draw_below(1) as usize;
        let mut rolls = roll + 1 + usize::from(difficulty);
        if rolls + active > 8 {
            rolls = 9 - active;
        }
        let mut used = vec![false; self.umods.len().max(256)];
        for &u in &umods[..active] {
            used[usize::from(u)] = true;
        }
        let mut slot = active;
        while rolls != 0 {
            let id = self.pick_umod(seed, class, difficulty, expansion, false, &used);
            if id == 0 {
                break;
            }
            umods[slot] = id as u8;
            rolls -= 1;
            slot += 1;
            used[id] = true;
        }
        false
    }

    /// Draw from up to 256 weighted candidates on the unit seed. Champions use `cpick` and ordinary
    /// rolls use `upick` on unused modifiers. Return zero for an empty pool.
    fn pick_umod(&self, seed: &mut Seed, class: i32, difficulty: u8, expansion: bool, champion: bool, used: &[bool]) -> usize {
        if difficulty >= 3 {
            return 0;
        }
        let diff = usize::from(difficulty);
        let mut candidates = Vec::new();
        let mut total = 0;
        for (index, umod) in self.umods.iter().enumerate() {
            let weight = if champion { umod.cpick[diff] } else { umod.upick[diff] };
            if weight > 0
                && umod.champion == champion
                && self.can_apply_umod(umod, class, expansion)
                && (champion || !used.get(index).copied().unwrap_or(false))
            {
                total += weight;
                candidates.push((index, weight));
                if candidates.len() >= 0x100 {
                    break;
                }
            }
        }
        let mut roll = seed.draw_below(total) as i32;
        for (index, weight) in candidates {
            if roll < weight {
                return index;
            }
            roll -= weight;
        }
        0
    }

    /// Native altar and statue rows follow the nine random-object placeholders.
    fn summit_object(&self, class: i32) -> bool {
        self.native_d2r && (583..=586).contains(&class)
    }

    pub(crate) fn object(&self, class: i32) -> io::Result<&ObjectRow> {
        usize::try_from(class)
            .ok()
            .and_then(|class| self.objects.get(class))
            .ok_or_else(|| unsupported("object class outside objects.bin"))
    }
}

/// One monster class in the region's rarity table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegionField {
    pub class: i32,
    pub rarity: i32,
    /// Preselected champion pack appearances.
    pub packs: i32,
    pub components: [[i32; 16]; 3],
}

impl RegionField {
    fn new(class: i32, rarity: i32) -> Self {
        Self {
            class,
            rarity,
            packs: 0,
            components: [[0; 16]; 3],
        }
    }
}

/// Monster roster and spawn counters for one level.
pub struct MonsterRegion {
    pub seed: Seed,
    pub fields: Vec<RegionField>,
    /// Number of entries participating in the rarity roll.
    pub counter: usize,
    pub(crate) total_rarity: i32,
    pub density: i32,
    pub boss_min: i32,
    pub boss_max: i32,
    pub(crate) uniques: i32,
    pub rooms_count: i32,
    pub(crate) level_rooms: i32,
    pub rooms_with_monsters: i32,
    pub spawn_count: i32,
    /// The level's Quest flag.
    pub quest: bool,
    /// Wanderers spawned in this level, capped at three.
    pub(crate) wanderers: i32,
}

/// Adjust the spawn count on alignment changes (evil 0, neutral 1, good 2, unset 4). Leaving evil
/// removes a counted monster and returning to evil from a known side adds it back. Quest levels
/// keep their count.
pub fn alignment_spawn_shift(quest: bool, previous: i32, current: i32) -> i32 {
    if quest || previous == current {
        return 0;
    }
    let mut shift = 0;
    if previous == 0 && matches!(current, 1 | 2) {
        shift -= 1;
    }
    if current == 0 && previous != 4 {
        shift += 1;
    }
    shift
}

impl MonsterRegion {
    /// The level's room count, taken when the spawn check first counted one of its rooms (0
    /// before).
    pub fn level_rooms(&self) -> i32 {
        self.level_rooms
    }

    /// Build regions in level order using one seed initialized with the starting word and 666.
    /// Normal uses `mon`, higher difficulties use `nmon`. Roll champion packs per rarity entry.
    /// Region `level - 1` holds that level's result.
    fn alloc(tables: &PopulationTables, init_seed: u32, last: i32, difficulty: u8) -> io::Result<Vec<Self>> {
        let mut seed = Seed::from_initial(init_seed);
        (1..=last)
            .map(|id| {
                let level = tables.levels.get(id as usize).ok_or_else(|| unsupported(format!("levels.bin has no row {id}")))?;
                Self::for_level(tables, level, &mut seed, difficulty)
            })
            .collect()
    }

    fn for_level(tables: &PopulationTables, level: &LevelRow, seed: &mut Seed, difficulty: u8) -> io::Result<Self> {
        let diff = usize::from(difficulty.min(2));
        let mut region = Self {
            seed: seed.clone(),
            fields: Vec::new(),
            counter: 0,
            total_rarity: 0,
            density: level.density[diff],
            boss_min: level.boss_min[diff],
            boss_max: level.boss_max[diff],
            uniques: 0,
            rooms_count: 0,
            level_rooms: -1,
            rooms_with_monsters: 0,
            spawn_count: 0,
            quest: level.quest,
            wanderers: 0,
        };
        let mut pool: Vec<i32> = if difficulty != 0 {
            level.nmonsters[..level.valid_nmon_count].to_vec()
        } else {
            level.monsters[..level.valid_mon_count].to_vec()
        };
        let picks = level.monster_count.min(13).min(pool.len() as i32);
        // MonStats flag byte 3 bit 4 (`rangedtype`).
        let ranged = |class: i32| tables.monster(class).is_ok_and(|row| row.flags[3] & 0x10 != 0);
        for picked in 0..picks {
            if pool.is_empty() {
                break;
            }
            let mut pick = region.seed.draw_below(pool.len() as i32) as usize;
            // The first pick of a level with `rangedspawn` redraws up to 20 times until a ranged
            // class comes up; the twentieth redraw stands untested.
            if picked == 0 && level.ranged != 0 {
                for _ in 0..20 {
                    if ranged(pool[pick]) {
                        break;
                    }
                    pick = region.seed.draw_below(pool.len() as i32) as usize;
                }
            }
            let class = pool.remove(pick);
            let row = tables.monster(class)?;
            if row.flags[0] & 1 != 0 {
                region.fields.push(RegionField::new(class, row.rarity));
                region.total_rarity += row.rarity;
                region.counter += 1;
            }
        }
        for index in 0..region.counter {
            let row = tables.monster(region.fields[index].class)?;
            roll_champion_pack(&mut region.seed, &mut region.fields[index], row, 3);
        }
        *seed = region.seed.clone();
        Ok(region)
    }
}

/// Roll component appearances for champion packs.
fn roll_champion_pack(seed: &mut Seed, field: &mut RegionField, row: &MonsterRow, num: i32) {
    let comps = &row.components;
    let mut pad = field.packs;
    let free = (1i32 << (row.frames & 31)).wrapping_sub(pad);
    let mut num = num.min(free);
    if num <= 0 {
        return;
    }
    if pad + num > 3 {
        num = 3 - pad;
    }
    if pad == 0 {
        for k in 0..16 {
            field.components[0][k] = if comps[k] <= 1 {
                0
            } else {
                seed.draw_below(comps[k]) as i32
            };
        }
        pad += 1;
        num -= 1;
    }
    field.packs = pad;
    if num == 0 {
        return;
    }
    let mut eligible: Vec<usize> = (0..16).filter(|&k| comps[k] > 1).collect();
    let (first, second) = match eligible.len() {
        1 => (eligible[0], eligible[0]),
        0 => return,
        n => {
            let r = seed.draw_below(n as i32) as usize;
            let first = eligible[r];
            eligible[r] = eligible[n - 1];
            (first, eligible[seed.draw_below(n as i32 - 1) as usize])
        }
    };
    for _ in 0..num {
        let p = pad as usize;
        field.components[p] = field.components[0];
        let mut retries = 3;
        loop {
            field.components[p][first] = seed.draw_below(comps[first]) as i32;
            if first != second {
                field.components[p][second] = seed.draw_below(comps[second]) as i32;
            }
            let mut duplicate = false;
            for j in 0..p {
                if field.components[j] == field.components[p] {
                    retries -= 1;
                    duplicate = true;
                }
            }
            if !duplicate || retries == 0 {
                break;
            }
        }
        pad += 1;
        field.packs = pad;
    }
}

/// Some preset classes allow only the original spawn position.
fn can_retry_spawn(class: i32) -> bool {
    !(class == 0xe5 || (0x11c..=0x120).contains(&class) || class == 0x188 || class == 0x189)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Components {
    /// One bounded draw per component.
    Rolled([i32; 16]),
    /// An index into the region field's champion packs.
    Pack(i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpawnSource {
    Preset,
    Leader,
    Minion,
    /// Wandering monster registered in node table 8.
    Wanderer,
}

/// The room level and item allocation before placement in the containing room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CreationLevel {
    pub id: i32,
    pub equipment: InitEquipment,
}

#[derive(Clone, Debug)]
pub struct MonsterSpawn {
    pub creation_level: CreationLevel,
    /// Room containing the final position.
    pub containing: Option<usize>,
    /// Spawn room and coordinate-list slot, which can differ from the final position.
    pub spawn_coord: Option<(usize, usize)>,
    /// Unit seed after rolling component appearance.
    pub(crate) component_seed: Seed,
    pub components: Components,
    /// Party and group draws made after the leader's own initialization.
    pub group_draws: u8,
    /// Fresh placement advanced the unit stream to schedule a delayed revival.
    pub rolled_preset_delay: bool,
    pub(crate) leader: Option<i32>,
    pub source: SpawnSource,
    pub(crate) size_x: i32,
    /// Collision pattern stamped on placement.
    pub(crate) pattern: i32,
    /// Dynamic path collision mask. Monsters created dead can use 0x8000.
    pub(crate) collision_flag: u16,
    /// Type bits, unique modifiers and name seed assigned during population.
    pub monster_type: u16,
    pub umods: [u8; 9],
    pub name_seed: u16,
    /// Superunique boss number, or -1 for other monsters.
    pub super_unique: i32,
    /// Last owner GUID and accumulated AI ownership flags.
    pub owner: Option<(u32, bool, bool)>,
    /// GUID of the leader whose minion list contains this unit.
    pub listed_by: Option<u32>,
    /// AI owner assigned to a boss minion.
    pub ai_owner: Option<u32>,
    /// Path inherited from a preset as (action, x, y) in world subtiles.
    pub map_ai: Option<Vec<(i32, i32, i32)>>,
    /// Modifier initializations in call order. Live units replay their stat, skill and event
    /// effects.
    pub inits: Vec<UmodInit>,
    /// Creation flag 8 or MonStats flag byte 2 bit 2 marks a summoner instead of counting the
    /// spawn.
    pub summoner: bool,
}

/// Live object shape, collision mask, subclass and selectability from objects.txt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectShape {
    pub size: [i32; 2],
    pub has_collision: [u8; 8],
    pub collision_type: u16,
    pub sub_class: u8,
    pub selectable: [u8; 8],
    pub restore: bool,
    pub restore_virgins: bool,
    pub cycle_anim: [u8; 8],
    pub modes: [u8; 8],
    pub frame_cnt: [u32; 8],
    frame_delta: [u16; 8],
    pub operate: u8,
    pub parm: [i32; 8],
    pub(crate) is_attackable: bool,
    pub(crate) monster_ok: bool,
    pub(crate) operate_range: u8,
    pub(crate) shrine_function: u8,
    pub damage: u8,
    pub init: u8,
    pub(crate) pre_operate: bool,
    pub(crate) door: bool,
}

impl ObjectShape {
    /// Duration in game frames for callbacks that follow the animation speed.
    pub fn animation_frames(&self, mode: usize) -> u32 {
        self.frame_cnt[mode].div_ceil(u32::from(self.frame_delta[mode]).max(1))
    }

    /// `(FrameCnt[mode] >> 8) + 1`: the delay of the object events armed at a mode's end.
    pub fn mode_end(&self, mode: usize) -> u32 {
        (self.frame_cnt.get(mode).copied().unwrap_or(0) >> 8) + 1
    }
}

#[derive(Clone, Debug, Default)]
pub struct ObjectSpawn {
    pub shrine: i32,
    pub(crate) trap: i32,
    pub(crate) locked: i32,
    pub selectable: i32,
    /// Chest seed at initialization, retained for the population digest as live drops advance.
    pub(crate) seed: Option<Seed>,
    /// Sparkly chest flag and drop item code.
    pub spark: u8,
    pub drop_code: u32,
    /// Initialization events in call order as (kind, delay in frames).
    pub events: Vec<(u8, u32)>,
    /// Urns and chests pack the trap ID and lock bit (0x80) into the shrine byte sent by 0x51. Keep
    /// both rolls separately.
    pub chest_byte: Option<u8>,
    /// Pre-operation flag set after initializing a random sparkly chest.
    pub(crate) pre_operate_flag: bool,
    /// Initialization can request collision removal, such as when a harem blocker opens.
    pub remove_collision: bool,
    /// The first client update sends 0x0E only if this flag is set. Assigning the initial mode
    /// directly leaves it clear. A mode update, including one that repeats the same mode, sets it
    /// during initialization, pre-operation or sparkly chest creation.
    pub do_update: bool,
}

impl ObjectSpawn {
    /// Apply the preset after ordinary chest initialization. The Maggot Lair rolls once more
    /// on the shared stream, even when the chest stays ordinary.
    pub(super) fn finish_sparkly_chest_preset(&mut self, level: i32, control: &mut ControlStream) {
        if !(0x3e..=0x40).contains(&level) || control.draw() % 100 <= 50 {
            self.spark = 1;
        }
        self.pre_operate_flag = true;
        self.do_update = true;
    }
}

/// State preventing corpse selection.
pub(crate) const STATE_CORPSE_NOSELECT: i32 = 118;
/// Quest IDs attached by SuperUnique and MonPlace spawns.
pub(crate) const QUESTINT_SEARCH_FOR_CAIN: i32 = 4;
pub(crate) const QUESTINT_FORGOTTEN_TOWER: i32 = 5;
pub(crate) const QUESTINT_BLACKENED_TEMPLE: i32 = 19;
pub(crate) const QUESTINT_TERRORS_END: i32 = 23;
pub(crate) const QUESTINT_SIEGE_ON_HAGGORATH: i32 = 31;
pub(crate) const QUESTINT_RITE_OF_PASSAGE: i32 = 35;
pub(crate) const QUESTINT_BETRAYAL_OF_HAGGORATH: i32 = 34;

/// Deferred effect recorded with the unit GUID for the live world to apply in call order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopulationHook {
    /// Attach the unit to a quest by ID.
    QuestAttach(i32),
    /// Notify quests that a unique monster spawned.
    UniqueSpawned,
    /// Enable a unit state.
    State(i32),
    /// Assign the specified monster AI.
    AttachAi(i32),
    /// Schedule an event by kind and delay in frames.
    Event(u8, u32),
    /// Prevent treasure drops.
    NoTreasure,
    /// Set the Summoner's unit and summoning flags.
    Summoner,
    /// Report monster creation to the Arcane Sanctuary quest.
    A2Q4MonsterCreate(i32),
    /// Equip the monster from its class table.
    EquipFromClassTable,
}

/// One unit created by population, in creation order.
#[derive(Clone, Debug)]
pub struct PopulatedUnit {
    pub kind: i32,
    pub class: i32,
    pub position: [i32; 2],
    /// Room requested at creation.
    pub room: usize,
    pub guid: i32,
    pub mode: i32,
    /// Initial seed pair (game draw, 666).
    pub initial_seed: Seed,
    /// The unit seed now.
    pub seed: Seed,
    pub monster: Option<MonsterSpawn>,
    pub object: Option<ObjectSpawn>,
    /// Preset non-monsters and restored objects carry resurrection and initialization flags.
    pub resurrect: bool,
    /// The unit's place in the order the units entered their rooms: an object enters its room
    /// after the units its init function created.
    pub placed: u32,
}

impl PopulatedUnit {
    /// Digest order starts with type, class, position, room, GUID, mode and initial seed. Monsters
    /// append their containing room, post-component and current seeds, components (0xffffffff and
    /// index for a pack) and leader GUID. Objects append shrine, trap, lock, selectability and
    /// chest seed.
    pub fn words(&self) -> Vec<u32> {
        let (s0, s1) = self.initial_seed.words();
        let mut w = vec![
            self.kind as u32,
            self.class as u32,
            self.position[0] as u32,
            self.position[1] as u32,
            self.room as u32,
            self.guid as u32,
            self.mode as u32,
            s0,
            s1,
        ];
        if let Some(m) = &self.monster {
            w.push(m.containing.map_or(u32::MAX, |room| room as u32));
            let (c0, c1) = m.component_seed.words();
            let (e0, e1) = self.seed.words();
            w.extend([c0, c1, e0, e1]);
            match m.components {
                Components::Rolled(values) => w.extend(values.map(|v| v as u32)),
                Components::Pack(index) => w.extend([u32::MAX, index as u32]),
            }
            w.push(m.leader.unwrap_or(0) as u32);
        }
        if let Some(o) = &self.object {
            w.extend([o.shrine as u32, o.trap as u32, o.locked as u32, o.selectable as u32]);
            let (o0, o1) = o.seed.as_ref().map_or((0, 0), Seed::words);
            w.extend([o0, o1]);
        }
        w
    }
}

/// One object-control stream per game. After `World::adopt_act_state` shares it, placement, traps,
/// timers and interactions in any act advance the stream for every act. A standalone world owns its
/// stream.
#[derive(Debug)]
pub struct ControlStream(std::sync::Arc<std::sync::Mutex<Seed>>);

impl ControlStream {
    pub fn new(seed: Seed) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(seed)))
    }

    /// The same stream, for an act that joins the game.
    pub fn share(&self) -> Self {
        Self(std::sync::Arc::clone(&self.0))
    }

    /// The seed for a call that takes `&mut Seed`. Keep the guard to that call: a second guard
    /// of the same game's stream would wait for it.
    pub fn seed(&mut self) -> std::sync::MutexGuard<'_, Seed> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A copy of the stream state for digests and comparisons.
    pub fn read(&self) -> Seed {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn draw(&mut self) -> u32 {
        self.seed().draw()
    }

    pub fn draw_below(&mut self, bound: i32) -> u32 {
        self.seed().draw_below(bound)
    }

    pub(crate) fn roll_range(&mut self, min: i32, max: i32) -> i32 {
        self.seed().roll_range(min, max)
    }

    pub fn words(&self) -> (u32, u32) {
        self.read().words()
    }

    pub(crate) fn low(&self) -> u32 {
        self.read().low()
    }
}

/// Initial game and region seeds, object-control draw and last GUID for each unit type.
#[derive(Clone, Debug)]
pub struct PopulationStart {
    pub game_seed: Seed,
    pub region_seed: u32,
    pub control_draw: u32,
    pub guids: [i32; 3],
}

/// Saved object or warp for an inactive room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InactiveObject {
    /// Either [`OBJECT`] or [`WARP`].
    pub kind: i32,
    pub class: i32,
    pub position: [i32; 2],
    pub mode: i32,
    /// Saved shrine ID.
    pub shrine: i32,
    /// High word of a shrine's activation frame, the GUID for classes 0x3b, 0x3c and 100, or zero
    /// otherwise.
    pub guid: u32,
    /// Low word of a shrine's activation frame or the sparkly chest flag. Classes that save a GUID
    /// store zero here.
    pub drop_item: u32,
    /// Saved item drop code.
    pub drop_code: u32,
    /// Game frame when the record was saved.
    pub frame: u32,
}

/// Cain's marker can run inside room population or later against the live town.
/// Keep the adjusted position between attempts, even when it crosses a room edge.
pub struct TownCainSearch {
    marker: (usize, [i32; 2]),
    current: (usize, [i32; 2]),
    attempt: u8,
}

impl TownCainSearch {
    pub fn new(room: usize, [x, y]: [i32; 2], contains: impl Fn(i32, i32) -> bool) -> Self {
        let point = (0..=20)
            .map(|step| [x + step, y + step])
            .find(|&[x, y]| contains(x, y) && contains(x + 1, y + 1))
            // After the last increment only x is overwritten, with the original y.
            .unwrap_or([y, y + 21]);
        Self { marker: (room, [x, y]), current: (room, point), attempt: 0 }
    }

    /// Only the final attempt uses the original marker without a collision search.
    pub fn next_attempt<M>(
        &mut self,
        map: &mut M,
        nearby: impl FnOnce(&mut M, usize, [i32; 2]) -> Option<usize>,
        search: impl FnOnce(&mut M, usize, [i32; 2]) -> Option<(usize, [i32; 2])>,
    ) -> Option<(usize, [i32; 2], i32)> {
        if self.attempt >= 22 {
            return None;
        }
        self.attempt += 1;
        if self.attempt == 22 {
            return Some((self.marker.0, self.marker.1, 15));
        }
        if self.attempt > 1 {
            let (room, [x, y]) = self.current;
            let point = [x + 1, y + 1];
            self.current = nearby(map, room, point).map(|r| (r, point)).unwrap_or(self.marker);
        }
        self.current = search(map, self.current.0, self.current.1).unwrap_or(self.marker);
        Some((self.current.0, self.current.1, if self.attempt == 1 { 5 } else { 10 }))
    }
}

/// Only a pending appearance can spawn at a marker. A blocked search leaves the
/// quest pending for town entry without triggering another attempt on handoff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TownCain {
    #[default]
    Inactive,
    Pending,
    Blocked,
    Placed(u32),
}

impl TownCain {
    pub const CLASS: i32 = 0x109;
}

/// Quest state for object initialization. A new game starts with the introduction checks set to
/// true and Cain's quest data cleared. The host synchronizes these fields and schedules the
/// Tristram portal one tick after [`QuestObjectView::portal_timer`] is armed.
#[derive(Clone, Debug)]
pub struct QuestObjectView {
    /// Whether the Forgotten Tower is outside its introduction.
    pub tower_not_intro: bool,
    /// Whether the Search for Cain is outside its introduction.
    pub cain_not_intro: bool,
    pub town_cain: TownCain,
    pub stones_restore_pending: bool,
    /// Second byte of the stone attempt count.
    pub portal_made: bool,
    /// Low byte of the stone attempt count.
    pub portal_timer_armed: bool,
    pub portal_guid: i32,
    pub stones_solved: bool,
    pub objects_activated: bool,
    /// Pending portal flags by stone class, starting at 0x11.
    pub portal_spawn_pending: [bool; 5],
    /// Set when the stone 0x11 armed the portal timer; the host adds the quest timer.
    pub portal_timer: bool,
    /// Invisible marker 0x3d arms the rescue with its GUID. The host attaches it to the quest.
    pub rescue_trigger: Option<i32>,
    /// Whether the Inifuss tree was saved and its current mode.
    pub tree_saved: bool,
    pub tree_mode: i32,
    /// Cain's gibbet state for the Search for Cain.
    pub gibbet_mode: u8,
    pub gibbet_saved: bool,
    pub gibbet_guid: i32,
    /// Malus state for Tools of the Trade.
    pub tools_not_intro: bool,
    pub malus_taken: u8,
    pub malus_mode: u8,
    pub malus_guid: i32,
    /// Countess chest initializers, in creation order.
    pub countess_new_chests: Vec<u32>,
    /// Act II and Act III quest object init state (`quest_obj_init::Act23QuestView`).
    pub act23: super::quest_obj_init::Act23QuestView,
    /// Act IV and V quest state for monster presets and object initializers 48, 55, 56 and 62 through 79.
    pub act45: crate::preset_resources::act45::quest_obj_init::Act45QuestObjectView,
}

impl Default for QuestObjectView {
    fn default() -> Self {
        Self {
            tower_not_intro: true,
            cain_not_intro: true,
            town_cain: TownCain::Inactive,
            stones_restore_pending: false,
            portal_made: false,
            portal_timer_armed: false,
            portal_guid: 0,
            stones_solved: false,
            objects_activated: false,
            portal_spawn_pending: [false; 5],
            portal_timer: false,
            rescue_trigger: None,
            tree_saved: false,
            tree_mode: 0,
            gibbet_mode: 0,
            gibbet_saved: false,
            gibbet_guid: 0,
            tools_not_intro: true,
            malus_taken: 0,
            malus_mode: 0,
            malus_guid: 0,
            countess_new_chests: Vec::new(),
            act23: super::quest_obj_init::Act23QuestView::default(),
            act45: Default::default(),
        }
    }
}

/// Gold from a placeholder, including the item and modifier seeds, GUID and gold amount for the
/// ground item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceholderGold {
    pub guid: i32,
    /// GUID of the placeholder. Initialization puts the pile on the room and update lists before
    /// the placeholder itself.
    pub object: i32,
    pub room: usize,
    pub position: [i32; 2],
    pub seed: (u32, u32),
    pub item_seed: (u32, u32),
    pub item_level: i32,
    pub gold: i32,
}

/// Inactive monster saved for restoration when its room reopens.
#[derive(Clone, Debug)]
pub struct InactiveSpawn {
    pub class: i32,
    pub position: [i32; 2],
    pub guid: i32,
    /// Type flag 4 restores the monster in dead mode.
    pub dead: bool,
    /// Saved monster type flags.
    pub type_flags: u32,
    /// Saved unique modifiers.
    pub umods: [u8; 9],
    /// Saved name seed.
    pub name_seed: u16,
    /// Saved boss number.
    pub boss_no: i32,
    /// Extended flag 0x100 relocates the live unit (see [`Self::record`]).
    pub deleted: bool,
    /// The caller's record this spawn restores.
    pub record: usize,
}

/// One Rogue Encampment room as the population reads it.
#[derive(Clone)]
pub struct TownPopRoom {
    /// World tiles.
    pub origin: [i32; 2],
    pub size: [i32; 2],
    pub flags: u32,
    /// Presets as (type, class, mode, room subtile x, y). Prepending units in map order reverses
    /// their order within the room.
    pub presets: Vec<[i32; 5]>,
    /// Paths in preset order as (action, x, y) in world subtiles.
    pub map_ai: Vec<Option<Vec<(i32, i32, i32)>>>,
    /// Warp presets from the tile pass precede `presets`.
    pub tile_units: Vec<[i32; 5]>,
    pub active: Option<ActiveRoom>,
}

/// The Summit keeps its object modes across room lifetimes. Each new placement
/// replaces the previous GUID before its collision footprint is stamped.
#[derive(Default)]
pub struct ColossalObjects {
    pub altar: Option<u32>,
    pub used: bool,
    pub statues: [Option<u32>; 3],
    pub modes: [u8; 3],
    pub wake_at: [Option<u32>; 3],
}

/// Population state for the tile stage. Town rooms come first when attached with
/// [`MoorPopulation::with_town`], followed by stage rooms.
pub struct MoorPopulation<'t> {
    pub stage: MoorTileStage,
    tables: Shared<'t, PopulationTables>,
    /// Shared game stream for live acts, loot and the area. A standalone world owns its stream.
    pub game_seed: GameStream,
    /// The generated levels of the stage in level order, each over a contiguous stage range.
    pub wild: Vec<WildLevel>,
    /// LevelDefs.Position selects preset entry points instead of the usual waypoint or warp.
    pub level_positions: Arc<[i32]>,
    /// Generated entry tiles and initial level seeds outside town.
    level_spawn_points: Arc<BTreeMap<i32, (Vec<[i32; 3]>, Seed)>>,
    /// Travel and monster placement draw from the same level stream.
    level_seeds: BTreeMap<i32, Seed>,
    /// The Rogue Encampment rooms, in the town plan's order.
    pub(crate) town: Vec<TownPopRoom>,
    /// The Rogue Encampment `MonsterRegion` (level 1).
    pub town_region: MonsterRegion,
    /// The act's town level id.
    pub(crate) town_level: i32,
    /// Nearby rooms for collision probes when the town is attached.
    near: Vec<Vec<usize>>,
    /// A generated room bordering a town room in its near list receives flag 0x800000.
    town_border: Vec<bool>,
    /// Once the near list exists, [`Self::town_border`] affects the level room count.
    near_initialized: Vec<bool>,
    combined: bool,
    /// Rooms allocated during the search for a spawn location.
    external: Vec<usize>,
    /// Cain's starting marker GUID and position for the rescue quest.
    pub cain_start: Option<(i32, [i32; 2])>,
    /// Quest-owned object init functions this pass leaves out, as `(object GUID, description)`.
    pub unported: Vec<(i32, String)>,
    /// The quest data the quest object inits read.
    pub quest_view: QuestObjectView,
    pub colossal: ColossalObjects,
    /// Preset paths keyed by the created object's GUID, in creation order.
    pub object_map_ai: Vec<(u32, Vec<(i32, i32, i32)>)>,
    /// The gold piles the gold placeholders spawned, in creation order.
    pub placeholder_gold: Vec<PlaceholderGold>,
    /// Theme item candidates as (spawn room, subtile position), drained into `World` for random
    /// item drops.
    pub grid_items: Vec<(usize, [i32; 2])>,
    /// Optional field table for free-position searches.
    pub field: Option<Shared<'t, crate::free_coords::ExpField>>,
    /// SuperUniques already spawned in this game.
    pub boss_flags: Vec<bool>,
    /// The game's Diablo Clone event: armed, the next SuperUnique to spawn is the clone.
    pub diablo_clone: crate::diablo_clone::DiabloClone,
    /// Initial region rosters before per-spawn additions. The live area replays additions from unit
    /// seeds and uses the first wild roster for its classes.
    pub roster: Vec<RegionField>,
    /// Initial monster regions by level ID, town first.
    pub rosters: Vec<(i32, Vec<RegionField>)>,
    /// Shared object-control stream seeded with (draw, 666).
    pub control: ControlStream,
    pub guids: [i32; 3],
    /// Last item GUID used by room gold or monster equipment, separate from warps.
    pub item_guid: i32,
    /// Units placed in their rooms so far ([`PopulatedUnit::placed`]).
    placements: u32,
    /// The game's GUID counters when the host shares them with its other unit creators
    /// ([`crate::unit_guids`]); [`Self::guids`] then follows them.
    pub shared_guids: Option<crate::unit_guids::UnitGuids>,
    /// The act room list, head first.
    pub act: Vec<usize>,
    dirty: bool,
    pub units: Vec<PopulatedUnit>,
    pub foreign_probes: u32,
    /// Deferred effects in call order as (unit GUID, hook).
    pub hooks: Vec<(u32, PopulationHook)>,
    /// Use expansion rules unless the creator chose classic.
    pub expansion: bool,
    /// Difficulty (0 Normal, 1 Nightmare, 2 Hell).
    pub(crate) difficulty: u8,
    /// Whether each room has completed its first population pass.
    pub populated: Vec<bool>,
    clients: Vec<bool>,
    /// Inactive monsters grouped by room coordinates, head first.
    pub inactive: Vec<Vec<InactiveSpawn>>,
    /// Inactive objects and warps by room, head first.
    pub inactive_objects: Vec<Vec<InactiveObject>>,
    /// Object units restored on room activation, including existing indices for unlinked portals.
    pub restored_objects: Vec<usize>,
    /// Frame used as the base for restoration timers.
    pub game_frame: u32,
    /// Whether this allocation of the room has processed inactive units.
    inactive_processed: Vec<bool>,
    /// Restored monsters as (unit index, record index).
    pub restored: Vec<(usize, usize)>,
    /// Records for live units relocated by extended flag 0x100.
    pub relocated: Vec<usize>,
    /// Explicit GUID used in place of the next counter value.
    passed_guid: Option<i32>,
    /// Pending waypoint activations as (player subtile, room), newest first.
    pub waypoint_activations: Vec<([i32; 2], usize)>,
    /// Act II staff tomb (0x42 through 0x48), or zero when unset.
    pub staff_tomb_level: i32,
    /// Cursor through the false tomb symbols.
    false_tomb_ring_index: usize,
    /// Object count used to select Uber Duriel's slot in the Forgotten Sands.
    uber_quest_object_count: u32,
    /// Low word of the initial game seed.
    init_seed_low: u32,
}

/// Monster region and population counters of one generated level.
pub struct WildLevel {
    pub id: i32,
    pub region: MonsterRegion,
    /// Stage rooms in level list order.
    pub(crate) rooms: std::ops::Range<usize>,
    /// The level rectangle in subtiles `[x0, y0, x1, y1)`.
    rect: [i32; 4],
    /// Level warp positions for spawn exclusion.
    warp_coords: Vec<[i32; 2]>,
    /// Per-level room count (i32::MAX until first population), populated room count and two sets of
    /// reserved positions. A counted waypoint shrine closes the density gate.
    objects: LevelObjectRng,
}

impl WildLevel {
    fn new(id: i32, region: MonsterRegion, rooms: std::ops::Range<usize>, stage: &[MoorRoomTiles]) -> Self {
        let level = &stage[rooms.clone()];
        let rect = [
            level.iter().map(|r| r.origin[0]).min().unwrap_or(0) * 5,
            level.iter().map(|r| r.origin[1]).min().unwrap_or(0) * 5,
            level.iter().map(|r| r.origin[0] + r.size[0]).max().unwrap_or(0) * 5,
            level.iter().map(|r| r.origin[1] + r.size[1]).max().unwrap_or(0) * 5,
        ];
        // Collect warp coordinates in room list order.
        let warp_coords = level
            .iter()
            .filter(|r| r.flags & 0x30000 != 0 || vis_warp(r.flags, &r.level_warps))
            .map(|r| [(r.origin[0] + r.size[0] / 2) * 5, (r.origin[1] + r.size[1] / 2) * 5])
            .collect();
        Self { id, region, rooms, rect, warp_coords, objects: LevelObjectRng { level_rooms: i32::MAX, ..Default::default() } }
    }
}

impl<'t> MoorPopulation<'t> {
    pub fn new(
        stage: MoorTileStage,
        tables: impl Into<Shared<'t, PopulationTables>>,
        start: PopulationStart,
    ) -> io::Result<Self> {
        Self::build(stage, tables, start, Vec::new(), TOWN as i32, 0)
    }

    #[cfg(test)]
    pub(crate) fn new_with_difficulty(
        stage: MoorTileStage,
        tables: impl Into<Shared<'t, PopulationTables>>,
        start: PopulationStart,
        difficulty: u8,
    ) -> io::Result<Self> {
        Self::build(stage, tables, start, Vec::new(), TOWN as i32, difficulty)
    }

    /// The act room set of both levels: town rooms `0..town.len()`, then the stage's rooms.
    /// The population of an act: its town level (`town_level`, the Rogue Encampment or Lut
    /// Gholein) with its rooms, and the stage's generated levels (Normal difficulty).
    pub(crate) fn with_town(
        stage: MoorTileStage,
        tables: impl Into<Shared<'t, PopulationTables>>,
        start: PopulationStart,
        town: Vec<TownPopRoom>,
        town_level: i32,
    ) -> io::Result<Self> {
        Self::with_town_difficulty(stage, tables, start, town, town_level, 0)
    }

    /// The population of an act at `difficulty` (`0 = Normal`, `1 = Nightmare`, `2 = Hell`).
    pub fn with_town_difficulty(
        stage: MoorTileStage,
        tables: impl Into<Shared<'t, PopulationTables>>,
        start: PopulationStart,
        town: Vec<TownPopRoom>,
        town_level: i32,
        difficulty: u8,
    ) -> io::Result<Self> {
        if town.is_empty() {
            return Err(unsupported("town level without rooms"));
        }
        let tables: Shared<'t, PopulationTables> = tables.into();
        let row = tables.levels.get(town_level as usize).ok_or_else(|| unsupported(format!("levels.bin has no town row {town_level}")))?;
        if row.themes != 0 {
            return Err(unsupported("town object themes"));
        }
        Self::build(stage, tables, start, town, town_level, difficulty)
    }

    fn build(
        stage: MoorTileStage,
        tables: impl Into<Shared<'t, PopulationTables>>,
        start: PopulationStart,
        town: Vec<TownPopRoom>,
        town_level: i32,
        difficulty: u8,
    ) -> io::Result<Self> {
        if difficulty >= 3 {
            return Err(unsupported(format!("invalid difficulty {difficulty}")));
        }
        let tables: Shared<'t, PopulationTables> = tables.into();
        // The stage's levels, each a contiguous room range in level order.
        let mut ranges: Vec<(i32, std::ops::Range<usize>)> = Vec::new();
        for (index, room) in stage.rooms.iter().enumerate() {
            match ranges.last_mut() {
                Some((id, range)) if *id == room.level => range.end = index + 1,
                Some((id, _)) if *id > room.level => return Err(unsupported("stage levels out of order")),
                _ => ranges.push((room.level, index..index + 1)),
            }
        }
        for &(id, _) in &ranges {
            let _row = tables.levels.get(id as usize).ok_or_else(|| unsupported(format!("levels.bin has no row {id}")))?;
            if id <= town_level {
                return Err(unsupported("a town level in the wild stage"));
            }
        }
        let last = ranges.last().map_or(2, |(id, _)| *id).max(town_level);
        let mut regions: Vec<Option<MonsterRegion>> =
            MonsterRegion::alloc(&tables, start.region_seed, last, difficulty)?.into_iter().map(Some).collect();
        let town_region = regions
            .get_mut(town_level as usize - 1)
            .and_then(Option::take)
            .ok_or_else(|| unsupported("no town region"))?;
        let wild: Vec<WildLevel> = ranges
            .into_iter()
            .map(|(id, range)| {
                let region = regions[id as usize - 1].take().ok_or_else(|| unsupported("a level twice in the stage"))?;
                Ok(WildLevel::new(id, region, range, &stage.rooms))
            })
            .collect::<io::Result<_>>()?;
        let count = stage.rooms.len() + town.len();
        let combined = !town.is_empty();
        let rosters = std::iter::once((town_level, town_region.fields.clone()))
            .chain(wild.iter().map(|level| (level.id, level.region.fields.clone())))
            .collect();
        Ok(Self {
            roster: wild.first().map(|level| level.region.fields.clone()).unwrap_or_default(),
            rosters,
            wild,
            level_positions: Default::default(),
            level_spawn_points: Default::default(),
            level_seeds: Default::default(),
            town,
            town_region,
            town_level,
            near: if combined { vec![Vec::new(); count] } else { Vec::new() },
            town_border: vec![false; stage.rooms.len()],
            near_initialized: vec![false; stage.rooms.len()],
            combined,
            external: Vec::new(),
            cain_start: None,
            unported: Vec::new(),
            quest_view: QuestObjectView::default(),
            colossal: ColossalObjects::default(),
            object_map_ai: Vec::new(),
            placeholder_gold: Vec::new(),
            item_guid: 0,
            placements: 0,
            grid_items: Vec::new(),
            field: None,
            boss_flags: vec![false; tables.super_uniques.len()],
            diablo_clone: crate::diablo_clone::DiabloClone::default(),
            stage,
            tables,
            init_seed_low: start.game_seed.words().0,
            game_seed: GameStream::new(start.game_seed),
            control: ControlStream::new(Seed::from_initial(start.control_draw)),
            guids: start.guids,
            shared_guids: None,
            act: Vec::new(),
            dirty: false,
            units: Vec::new(),
            foreign_probes: 0,
            hooks: Vec::new(),
            expansion: true,
            difficulty,
            populated: vec![false; count],
            clients: vec![false; count],
            inactive: vec![Vec::new(); count],
            inactive_objects: vec![Vec::new(); count],
            restored_objects: Vec::new(),
            game_frame: 0,
            inactive_processed: vec![false; count],
            restored: Vec::new(),
            relocated: Vec::new(),
            passed_guid: None,
            waypoint_activations: Vec::new(),
            staff_tomb_level: 0,
            false_tomb_ring_index: 0,
            uber_quest_object_count: 0,
        })
    }

    /// Store the map seed's low word. Standalone worlds use their starting game seed. Live games
    /// supply the map word at creation and when installing each act.
    pub fn set_init_seed_low(&mut self, low: u32) {
        self.init_seed_low = low;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn init_seed_low(&self) -> u32 {
        self.init_seed_low
    }

    /// Build tiles if activation has not done so, then prepend the new room to the act list.
    pub fn activate(&mut self, room: usize) -> io::Result<()> {
        if self.act.contains(&room) {
            return Ok(());
        }
        let moor = self.moor_index(room).ok_or_else(|| unsupported("activate on a town room"))?;
        self.stage.activate(moor)?;
        if self.stage.rooms[moor].active.is_none() {
            return Err(unsupported("Blood Moor room without tiles"));
        }
        self.act.insert(0, room);
        self.dirty = true;
        Ok(())
    }

    /// Prepend a town room with its rolled seed and initialized collision grid.
    pub fn activate_town(&mut self, room: usize, seed: Seed, cells: Vec<u16>, tile_units: Vec<[i32; 5]>) -> io::Result<()> {
        if self.act.contains(&room) {
            return Ok(());
        }
        let town = self.town.get_mut(room).ok_or_else(|| unsupported("town room outside the plan"))?;
        if cells.len() != (town.size[0] * 5 * town.size[1] * 5) as usize {
            return Err(unsupported("town collision grid size differs from the room"));
        }
        town.active = Some(ActiveRoom { seed, cells });
        town.tile_units = tile_units;
        self.act.insert(0, room);
        self.dirty = true;
        Ok(())
    }

    /// Rooms allocated by recent population passes in allocation order.
    pub fn take_external(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.external)
    }

    /// Keep the logical near list with town attached. Collision probes use only neighbors with
    /// allocated rooms.
    pub fn set_near(&mut self, room: usize, near: &[usize]) {
        if let Some(slot) = self.near.get_mut(room) {
            slot.clear();
            slot.extend_from_slice(near);
        }
        // Town indices precede stage indices, so a nearby town room marks this room as bordering
        // town.
        if let Some(m) = self.moor_index(room) {
            let town = self.town.len();
            self.town_border[m] = near.iter().any(|&r| r < town);
        }
    }

    /// Once the near list is initialized, the town border flag participates in room counts.
    pub fn set_near_initialized(&mut self, room: usize) {
        if let Some(m) = self.moor_index(room) {
            self.near_initialized[m] = true;
        }
    }

    /// Exclude rooms with flag 0x800000 from population. This covers presets with Populate
    /// disabled, rooms with initialized warp tiles and rooms bordering town after their near lists
    /// are built.
    fn unpopulated(&self, m: usize) -> bool {
        let r = &self.stage.rooms[m];
        r.flags & 0x800000 != 0 || r.warp_flag || self.town_border[m]
    }

    /// Count rooms without 0x800000 on the first read. Warp and town border exclusions take effect
    /// only after tiles and near lists respectively have been initialized.
    fn level_room_count(&self, w: usize) -> i32 {
        self.wild[w]
            .rooms
            .clone()
            .filter(|&m| {
                let r = &self.stage.rooms[m];
                !(r.flags & 0x800000 != 0 || r.warp_flag || (self.town_border[m] && self.near_initialized[m]))
            })
            .count() as i32
    }

    /// The stage index of a Blood Moor room.
    fn moor_index(&self, room: usize) -> Option<usize> {
        room.checked_sub(self.town.len())
    }

    /// Warp presets created when building this room's tiles.
    pub fn tile_units(&self, room: usize) -> &[[i32; 5]] {
        match self.moor_index(room) {
            None => self.town.get(room).map_or(&[], |r| &r.tile_units),
            Some(m) => self.stage.rooms.get(m).map_or(&[], |r| &r.units),
        }
    }

    fn is_town(&self, room: usize) -> bool {
        room < self.town.len()
    }

    /// Return zero for rooms excluded by flag 0x800000, otherwise their level. Town rooms use the
    /// plan flags.
    pub fn populated_level(&self, room: usize) -> i32 {
        let unpopulated = match self.moor_index(room) {
            None => self.town.get(room).is_some_and(|r| r.flags & 0x800000 != 0),
            Some(m) => m < self.stage.rooms.len() && self.unpopulated(m),
        };
        if unpopulated { 0 } else { self.level_id(room) }
    }

    /// Origin and size in world tiles, plus room flags.
    pub(super) fn geometry(&self, room: usize) -> ([i32; 2], [i32; 2], u32) {
        match self.moor_index(room) {
            None => {
                let r = &self.town[room];
                (r.origin, r.size, r.flags)
            }
            Some(m) => {
                let r = &self.stage.rooms[m];
                (r.origin, r.size, r.flags)
            }
        }
    }

    /// Town rooms have a single coordinate region. Generated rooms use their tile-stage lists in
    /// order.
    fn coord_entries(&self, room: usize) -> io::Result<Vec<CoordEntry>> {
        match self.moor_index(room) {
            None => {
                let (origin, size, _) = self.geometry(room);
                Ok(CoordList::single(origin, size).entries().to_vec())
            }
            Some(m) => Ok(self
                .stage
                .coord_list(m)
                .ok_or_else(|| unsupported("a populated room without a coord list"))?
                .entries()
                .to_vec()),
        }
    }

    /// Coordinate regions for live AI position and index lookups.
    pub fn live_coords(&self, room: usize) -> Option<LiveCoords> {
        let entries = self.coord_entries(room).ok()?;
        let (origin, _, _) = self.geometry(room);
        let (cells, stride) = match self.moor_index(room).and_then(|m| self.stage.coord_list(m)?.cells()) {
            Some((cells, stride)) => (cells.to_vec(), stride),
            None => (Vec::new(), 0),
        };
        Some(LiveCoords {
            origin,
            entries: entries.iter().map(|entry| (entry.index, entry.rect.map(|v| v * 5))).collect(),
            cells,
            stride,
        })
    }

    /// Look up a world subtile in the room's regions. Empty cells return `None`.
    fn coord_at_subtile(&self, room: usize, at: [i32; 2]) -> io::Result<Option<Coord>> {
        let Some(m) = self.moor_index(room) else {
            let (origin, size, _) = self.geometry(room);
            return Ok(Some(Coord::new(room, 0, CoordList::single(origin, size).entry(0))));
        };
        let list = self.stage.coord_list(m).ok_or_else(|| unsupported("a populated room without a coord list"))?;
        Ok(list.slot_at_subtile(self.stage.rooms[m].origin, at).map(|slot| Coord::new(room, slot, list.entry(slot))))
    }

    /// Return the region index in the containing room, or zero if no room contains the point.
    fn grid_index(&self, room: usize, at: [i32; 2]) -> i32 {
        let Some(better) = self.better_room(room, at) else {
            return 0;
        };
        match self.moor_index(better) {
            None => 1,
            Some(m) => self.stage.coord_list(m).map_or(-1, |list| list.grid_index(self.stage.rooms[m].origin, at)),
        }
    }

    /// The subtile rectangle `[x0, y0, x1, y1)` of a room.
    fn subtile_rect(&self, room: usize) -> [i32; 4] {
        let (origin, size, _) = self.geometry(room);
        [origin[0] * 5, origin[1] * 5, (origin[0] + size[0]) * 5, (origin[1] + size[1]) * 5]
    }

    fn contains(&self, room: usize, [x, y]: [i32; 2]) -> bool {
        let [x0, y0, x1, y1] = self.subtile_rect(room);
        (x0..x1).contains(&x) && (y0..y1).contains(&y)
    }

    pub fn active(&self, room: usize) -> Option<&ActiveRoom> {
        match self.moor_index(room) {
            None => self.town.get(room)?.active.as_ref(),
            Some(m) => self.stage.rooms.get(m)?.active.as_ref(),
        }
    }

    pub fn active_mut(&mut self, room: usize) -> Option<&mut ActiveRoom> {
        match self.moor_index(room) {
            None => self.town.get_mut(room)?.active.as_mut(),
            Some(m) => self.stage.rooms.get_mut(m)?.active.as_mut(),
        }
    }

    /// The index in [`Self::wild`] of a stage room's level.
    fn wild_index(&self, room: usize) -> Option<usize> {
        let stage = self.moor_index(room)?;
        self.wild.iter().position(|level| level.rooms.contains(&stage))
    }

    fn wild_of(&self, room: usize) -> io::Result<usize> {
        self.wild_index(room).ok_or_else(|| unsupported("a stage room outside the generated levels"))
    }

    /// Select the variant of `class` appropriate for `level`.
    pub fn level_base(&self, level: i32, class: i32) -> i32 {
        self.tables.level_monster(level, class)
    }

    /// Melee AI checks for an obstructed target beyond this distance. Zero disables the check.
    pub fn level_mon_spc_walk(&self, level: i32) -> u8 {
        self.tables.levels.get(level as usize).map_or(0, |row| row.mon_spc_walk)
    }

    pub(crate) fn level_id(&self, room: usize) -> i32 {
        match self.wild_index(room) {
            Some(w) => self.wild[w].id,
            None => self.town_level,
        }
    }

    fn level_row(&self, room: usize) -> &LevelRow {
        &self.tables.levels[self.level_id(room) as usize]
    }

    /// The installed tables of the pass.
    pub fn tables(&self) -> &PopulationTables {
        &self.tables
    }

    /// A handle on the installed tables of the pass that does not borrow the pass.
    pub fn shared_tables(&self) -> Shared<'t, PopulationTables> {
        self.tables.clone()
    }

    /// Count a newly unique unit once in its level's region. Levels outside this population have no
    /// region to update.
    pub fn count_unique_in_level(&mut self, level: i32, already_unique: bool) {
        if already_unique {
            return;
        }
        if let Some(wild) = self.wild.iter_mut().find(|w| w.id == level) {
            wild.region.uniques += 1;
        } else if level == self.town_level {
            self.town_region.uniques += 1;
        }
    }

    /// Unique monsters counted for this level by [`Self::count_unique_in_level`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn uniques_in_level(&self, level: i32) -> Option<i32> {
        match self.wild.iter().find(|w| w.id == level) {
            Some(wild) => Some(wild.region.uniques),
            None => (level == self.town_level).then_some(self.town_region.uniques),
        }
    }

    /// The `MonsterRegion` of the room's level.
    fn region_mut(&mut self, room: usize) -> &mut MonsterRegion {
        match self.wild_index(room) {
            Some(w) => &mut self.wild[w].region,
            None => &mut self.town_region,
        }
    }

    /// Remove the room from the act and release its seed and collision grid. Generated rooms also
    /// release tiles. Keep the room plan and populated flag.
    pub fn free(&mut self, room: usize) {
        self.act.retain(|&r| r != room);
        match self.moor_index(room) {
            None => self.town[room].active = None,
            Some(m) => self.stage.free_room_ex(m),
        }
        self.inactive_processed[room] = false;
    }

    /// Allocating a room in either level marks the act dirty.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// `MonStats2.restore` of a class (0 for a class outside the table).
    pub fn restore_flag(&self, class: i32) -> u8 {
        self.tables.monster(class).map_or(0, |row| row.restore)
    }

    /// Advance an allocated room's seed by one draw.
    pub fn roll_room_seed(&mut self, room: usize) -> u32 {
        self.room_seed(room).draw()
    }

    /// Rooms containing at least one client.
    pub fn set_clients(&mut self, rooms: &[usize]) {
        self.clients.iter_mut().for_each(|c| *c = false);
        for &room in rooms {
            self.clients[room] = true;
        }
    }

    /// Diagnostic population log (`D2_POP_TRACE=<file>`, read once): one fixed line format, so
    /// two runs can be aligned on their game seed draws room by room.
    fn pop_trace_path() -> Option<&'static std::path::Path> {
        static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        PATH.get_or_init(|| std::env::var_os("D2_POP_TRACE").map(std::path::PathBuf::from)).as_deref()
    }

    fn pop_trace_line(&self, line: std::fmt::Arguments<'_>) {
        if let Some(path) = Self::pop_trace_path() {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(file, "{line}");
            }
        }
    }

    /// A `room` / `populated` line: level, room origin and size in subtiles, the populated (1)
    /// and inactive-processed (2) bits, clients, game seed and room seed.
    fn pop_trace(&mut self, what: &str, room: usize) {
        if Self::pop_trace_path().is_none() {
            return;
        }
        let level = self.wild_index(room).map_or(1, |w| self.wild[w].id);
        let (origin, size, _) = self.geometry(room);
        let (gl, gh) = self.game_seed.words();
        let (rl, rh) = self.active(room).map_or((0, 0), |a| a.seed.words());
        let flags = u32::from(self.populated[room]) | (u32::from(self.inactive_processed[room]) << 1);
        self.pop_trace_line(format_args!(
            "{what} frame={} level={level} room={},{} size={},{} flags={flags:x} clients={} gs={gl:08x}:{gh:08x} rs={rl:08x}:{rh:08x}",
            self.game_frame, origin[0] * 5, origin[1] * 5, size[0] * 5, size[1] * 5, u8::from(self.clients[room])
        ));
    }

    /// Process newly activated rooms for this act.
    pub fn init_new_rooms(&mut self) -> io::Result<()> {
        self.init_new_rooms_with_items(|_, _| {})
    }

    /// The host owns saved items. Allocate their units during each room's restore
    /// so the following objects and rooms draw from the advanced game stream.
    /// Report the last completed placement to order item links during handoff.
    pub fn init_new_rooms_with_items(&mut self, mut restore_items: impl FnMut(usize, u32)) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if Self::pop_trace_path().is_some() {
            let (gl, gh) = self.game_seed.words();
            self.pop_trace_line(format_args!("pass frame={} act=0 gs={gl:08x}:{gh:08x}", self.game_frame));
        }
        for room in self.act.clone() {
            self.set_room_flags_with_items(room, &mut restore_items)?;
        }
        self.dirty = false;
        Ok(())
    }

    /// Try a wanderer, then populate a new room or restore inactive units once for an existing
    /// room.
    pub fn set_some_room_flags(&mut self, room: usize) -> io::Result<()> {
        self.set_room_flags_with_items(room, &mut |_, _| {})
    }

    pub fn set_room_flags_with_items(&mut self, room: usize, restore_items: &mut dyn FnMut(usize, u32)) -> io::Result<()> {
        self.pop_trace("room", room);
        // Check for wanderers before consulting the populated flag.
        let draw = self.room_seed(room).draw();
        if draw & 0x7fff == 0 && !self.clients[room] {
            let diff = usize::from(self.difficulty.min(2));
            let level = self.level_row(room);
            if level.wander && level.density[diff] != 0 {
                self.init_wandering(room)?;
            }
        }
        if !self.populated[room] {
            self.spawn_presets(room)?;
            self.room_init_with_items(room, restore_items)?;
            self.populate_objects(room)?;
            self.spawn_room_monsters(room)?;
            self.populated[room] = true;
            self.inactive_processed[room] = true;
            self.pop_trace("populated", room);
        } else if !self.inactive_processed[room] {
            self.room_init_with_items(room, restore_items)?;
            self.inactive_processed[room] = true;
        }
        Ok(())
    }

    /// Act I has a single wandering class (0x10e). Spawn it in neutral mode at a random valid
    /// position.
    fn init_wandering(&mut self, room: usize) -> io::Result<()> {
        const WANDERING_CLASS: i32 = 0x10e;
        if self.room_seed(room).draw() % 100 >= 3 || self.region_mut(room).wanderers >= 3 {
            return Ok(());
        }
        // A bound of one still advances the room seed. Only nonpositive bounds skip the draw.
        self.room_seed(room).draw();
        let Some(at) = self.find_random_position(room, WANDERING_CLASS)? else {
            return Ok(());
        };
        let Some(unit) = self.create_monster(room, None, at, WANDERING_CLASS, 1, -1, 0, None)? else {
            return Ok(());
        };
        if let Some(monster) = self.units[unit].monster.as_mut() {
            monster.source = SpawnSource::Wanderer;
        }
        self.region_mut(room).wanderers += 1;
        Ok(())
    }

    /// Restore monsters head first. Node-table records require evil alignment. Ordinary monsters
    /// retry the saved position, then a random position and a spiral search. Unique and minion
    /// records restore their own modifiers. Apply the saved alignment before updating the region.
    /// Extended flag 0x100 moves a live unit without adjusting region counts and queues its record
    /// in [`Self::relocated`].
    pub fn room_init(&mut self, room: usize) -> io::Result<()> {
        self.room_init_with_items(room, &mut |_, _| {})
    }

    fn room_init_with_items(&mut self, room: usize, restore_items: &mut dyn FnMut(usize, u32)) -> io::Result<()> {
        const DIABLO: i32 = 0xf3;
        let cleared = self.quest_view.act45.a4q2_all_seals_activated
            && self.level_id(room) == crate::preset_resources::act45::CHAOS_SANCTUARY;
        for record in std::mem::take(&mut self.inactive[room]) {
            // Discard living occupants before relocation or any placement draws.
            // Corpses and Diablo still follow the ordinary restoration path.
            if cleared && !record.dead && record.class != DIABLO {
                continue;
            }
            if record.deleted {
                // Move the existing population entry to the saved room and position.
                if let Some(unit) = self.units.iter_mut().rev().find(|u| u.kind == MONSTER && u.guid == record.guid) {
                    unit.room = room;
                    unit.position = record.position;
                }
                self.relocated.push(record.record);
                continue;
            }
            let flags = record.type_flags;
            if flags & 0x400 != 0 && (flags & 0x100 != 0 || flags & 0x80 != 0) {
                continue;
            }
            let row = self.tables.monster(record.class)?;
            let mut spawn_flags = if flags & 0x40 != 0 { 0x6a } else { 0x62 };
            if row.flags[1] & 0x40 != 0 {
                spawn_flags |= 0x80;
            }
            let spawn_type = if flags & 0x20 != 0 { 2 } else { u8::from(flags & 1 != 0) };
            let unit = match spawn_type {
                0 => self.restore_spawn(room, &record, if record.dead { 12 } else { 1 }, spawn_flags, true)?,
                1 => self.server_spawn_monster(room, &record)?,
                _ => self.spawn_with_unique_modifiers(room, &record)?,
            };
            let mut alignment = 0;
            if flags & 0x100 != 0 {
                alignment = 2;
            }
            if flags & 0x80 != 0 {
                alignment = 1;
            }
            // The record already belongs to this level. Use the restored alignment for its region
            // update.
            let counted = flags & 0x40 == 0;
            match unit {
                Some(unit) => {
                    self.restore_alignment(unit, alignment)?;
                    if counted && alignment == 0 {
                        let bit0 = self.spawn_data(unit).monster_type & MONTYPE_BIT0 != 0;
                        let region = self.region_mut(room);
                        region.spawn_count -= 1;
                        if bit0 {
                            region.uniques -= 1;
                        }
                    }
                    self.restored.push((unit, record.record));
                }
                None if counted && !record.dead && alignment == 0 => self.region_mut(room).spawn_count -= 1,
                None => {}
            }
        }
        restore_items(room, self.placements);
        // Restore objects and warps head first after monsters and items. Reuse the saved mode and
        // give each warp a new GUID.
        for record in std::mem::take(&mut self.inactive_objects[room]) {
            if record.kind == WARP {
                self.new_unit(WARP, record.class, record.position, room, record.mode);
                continue;
            }
            // Both portal classes stay in the unit table. Relinking uses the saved GUID and
            // current mode without running an initializer or drawing a seed or a new GUID.
            if matches!(record.class, 0x3b | 0x3c) {
                if let Some(index) = self.units.iter().rposition(|u| u.kind == OBJECT && u.guid as u32 == record.guid) {
                    let unit = &mut self.units[index];
                    unit.room = room;
                    unit.position = record.position;
                    unit.mode = record.mode;
                    unit.object.get_or_insert_with(ObjectSpawn::default).shrine = record.shrine;
                    self.place_object(index);
                    let row = self.tables.object(record.class)?;
                    if row.has_collision.get(record.mode as usize).is_some_and(|&flag| flag != 0) {
                        self.add_vector(room, record.position, row.size, row.collision_type());
                    }
                    self.restored_objects.push(index);
                }
                continue;
            }
            if record.class == 0x23d {
                continue;
            }
            if record.class > 0x23d && !self.tables.summit_object(record.class) {
                return Err(unsupported("restored object class above 0x23d (ServerInitUnitObject)"));
            }
            let row = self.tables.object(record.class)?.clone();
            let unit = self.create_object(record.class, record.position, room, record.mode)?;
            self.units[unit].resurrect = true;
            self.restore_object(unit, &row, &record)?;
            self.restored_objects.push(unit);
        }
        Ok(())
    }

    /// Restore object timers as delays from `game_frame`. The world schedules elapsed events for
    /// the next frame.
    ///
    /// For a saved shrine, combine the low words of the GUID and drop fields into event 5's frame
    /// and restore the shrine ID. Ignore a zero timer or a negative high word.
    ///
    /// For a growing object below its final stage (twice `Parm[2]`), advance at most one stage for
    /// elapsed time. Schedule event 2 for remaining stages at `Parm[0]` intervals. Other objects
    /// recover their shrine ID, sparkly chest flag and nonzero drop code.
    fn restore_object(&mut self, unit: usize, row: &ObjectRow, record: &InactiveObject) -> io::Result<()> {
        let now = self.game_frame;
        let mode = self.units[unit].mode;
        let object = self.units[unit].object.get_or_insert_with(ObjectSpawn::default);
        object.chest_byte = None;
        if row.sub_class & 1 != 0 && record.frame != 0 {
            let high = record.guid as u16;
            let respawn = (u32::from(high) << 16) | u32::from(record.drop_item as u16);
            if respawn != 0 && (high as i16) >= 0 {
                object.events.push((5, respawn.saturating_sub(now)));
            }
            object.shrine = record.shrine;
            return Ok(());
        }
        if row.sub_class & 0x20 == 0 {
            object.shrine = record.shrine;
            object.spark = record.drop_item as u8;
            if record.drop_code != 0 {
                object.drop_code = record.drop_code;
            }
            return Ok(());
        }
        let max_stage = (row.parm[2] * 2) as u8;
        if (record.shrine as u8) >= max_stage {
            return Ok(());
        }
        let interval = row.parm[0];
        if interval == 0 {
            return Err(unsupported("growable object restore with Parm[0] 0 (halt)"));
        }
        let mut new_mode = mode;
        let stage = if (record.frame as i32) < interval.wrapping_add(now as i32) {
            let steps = (now.wrapping_sub(record.frame) as i32 / interval).min(1);
            let stage = (record.shrine as u8).wrapping_add(steps as u8).min(max_stage);
            new_mode = 2 - i32::from(stage) / row.parm[2];
            if new_mode > 2 {
                object.shrine = i32::from(max_stage);
                self.units[unit].mode = 0;
                return Ok(());
            }
            stage
        } else {
            record.shrine as u8
        };
        object.shrine = i32::from(stage);
        let mut cursor = interval;
        for _ in stage..max_stage {
            object.events.push((2, cursor as u32));
            cursor = cursor.wrapping_add(interval);
        }
        self.units[unit].mode = new_mode;
        Ok(())
    }

    /// Draw the pile count and two offsets per pile from the control stream. Require a clear cell
    /// under 0x3f11 in the placeholder's room.
    fn gold_placeholder(&mut self, unit: usize, monster_level: i32) -> io::Result<()> {
        let room = self.units[unit].room;
        let [x, y] = self.units[unit].position;
        let count = self.control.draw() % 9 + 1;
        // Probe relative to the last accepted pile. On success, update the position relative to the
        // original object.
        let object = self.units[unit].guid;
        let mut spawn = [x, y];
        for _ in 0..count {
            let dx = (self.control.draw() & 3) as i32;
            let dy = (self.control.draw() & 3) as i32;
            if self.better(room, [spawn[0] + dx, spawn[1] + dy]) == Some(room) {
                spawn = [x + dx, y + dy];
                if self.check_vector(room, spawn, [1, 1], 0x3f11) == 0 {
                    self.spawn_gold_in_room(room, spawn, monster_level, object)?;
                }
            }
        }
        Ok(())
    }

    /// Reduce monster level by one above level 1. Start the free-cell search at (x + 2, y + 3) if
    /// it has a room, otherwise at the pile. Check masks 0x3e01 and 0x801. Draw the item and
    /// modifier seeds from the game stream before allocating the GUID, then roll gold on the item
    /// seed.
    fn spawn_gold_in_room(&mut self, room: usize, at: [i32; 2], monster_level: i32, object: i32) -> io::Result<()> {
        let level = if monster_level > 1 { monster_level - 1 } else { monster_level };
        let shifted = [at[0] + 2, at[1] + 3];
        let mut point = if self.better(room, shifted).is_some() { shifted } else { at };
        let field = self.field.clone();
        let path = field.as_deref().map(|field| FieldPath { field, origin: at, mask: 0x801 });
        let found = get_free_coordinates_in(self, Some(room), &mut point, path, 1, 0x3e01, true, 0x32, 1);
        let Some(spawn_room) = found else { return Ok(()) };
        let mut seed = Seed::from_initial(self.game_seed.draw());
        let item_seed = Seed::from_initial(self.game_seed.draw());
        let guid = self.next_item_guid();
        // A ground item in mode 3 stamps 0x200 on one cell in its spawn room.
        self.add_vector(spawn_room, point, [1, 1], 0x200);
        let initial = seed.words();
        let item_level = level.max(1);
        let mut gold = (seed.draw_below(item_level.wrapping_mul(5)) as i32).wrapping_add(item_level);
        if gold <= 0 {
            gold = 1;
        }
        self.placeholder_gold.push(PlaceholderGold { guid, object, room: spawn_room, position: point, seed: initial, item_seed: item_seed.words(), item_level, gold });
        Ok(())
    }

    /// Restore alignment before updating the region. Adjust the creation level's spawn count from
    /// the class alignment (MonStats 1 good, 2 neutral), except for dying or dead monsters and
    /// summoners.
    fn restore_alignment(&mut self, unit: usize, alignment: i32) -> io::Result<()> {
        let (class, mode, room) = (self.units[unit].class, self.units[unit].mode, self.units[unit].room);
        let Some(monster) = self.units[unit].monster.as_ref() else { return Ok(()) };
        if monster.summoner || matches!(mode, 0 | 12) {
            return Ok(());
        }
        let previous = match self.tables.monster(class)?.align {
            1 => 2,
            2 => 1,
            _ => 0,
        };
        let region = self.region_mut(room);
        region.spawn_count += alignment_spawn_shift(region.quest, previous, alignment);
        Ok(())
    }

    /// Reuse the saved GUID and try radii -1 and 5, then a random position without warp checks,
    /// then an optional size-one spiral under mask 0x3c01.
    fn restore_spawn(&mut self, room: usize, record: &InactiveSpawn, mode: i32, flags: u32, spiral: bool) -> io::Result<Option<usize>> {
        self.passed_guid = Some(record.guid);
        let mut unit = None;
        for radius in [-1, 5] {
            unit = self.create_monster(room, None, record.position, record.class, mode, radius, flags, None)?;
            if unit.is_some() {
                break;
            }
        }
        if unit.is_none()
            && let Some(at) = self.find_random_position(room, record.class)?
        {
            self.passed_guid = Some(record.guid);
            unit = self.create_monster(room, None, at, record.class, mode, -1, flags, None)?;
        }
        if unit.is_none()
            && spiral
            && let Some((spawn_room, at)) = self.find_free_coord_spiral(room, record.position, 1, 0x3c01)
        {
            self.passed_guid = Some(record.guid);
            unit = self.create_monster(spawn_room, None, at, record.class, mode, -1, flags, None)?;
        }
        self.passed_guid = None;
        Ok(unit)
    }

    /// Restore the unique monster in neutral mode with flags 0x62 and self-ownership. Copy the
    /// champion bit and modifiers. Run enchantments before restoring the saved name seed so the
    /// name roll still advances the stream. Repeat Aura Enchanted for 0x1e and restore the
    /// SuperUnique boss number when present.
    fn server_spawn_monster(&mut self, room: usize, record: &InactiveSpawn) -> io::Result<Option<usize>> {
        let Some(unit) = self.restore_spawn(room, record, 1, 0x62, true)? else {
            return Ok(None);
        };
        self.set_unique_monster_type(unit);
        self.spawn_data(unit).monster_type |= MONTYPE_BIT0;
        self.assign_minion_owner(unit, self.units[unit].guid as u32, true, false);
        let data = self.spawn_data(unit);
        if record.type_flags & 2 != 0 {
            data.monster_type |= MONTYPE_CHAMPION;
        } else {
            data.monster_type &= !MONTYPE_CHAMPION;
        }
        data.umods = record.umods;
        self.apply_enchantments(None, unit, false, 0, 0)?;
        let data = self.spawn_data(unit);
        data.name_seed = record.name_seed;
        if record.umods.contains(&AURA_ENCHANTED) {
            self.dispatch_umod_init(unit, AURA_ENCHANTED, true);
        }
        let data = self.spawn_data(unit);
        if record.type_flags & 0x800 != 0 {
            data.monster_type |= MONTYPE_SUPERUNIQUE;
            data.super_unique = record.boss_no;
            self.restore_super_unique_hooks(unit, record.boss_no);
        }
        Ok(Some(unit))
    }

    /// Restore by saved boss number. Fresh placement alone creates the pack, overrides AI
    /// and notifies quests of a new unique spawn.
    fn restore_super_unique_hooks(&mut self, unit: usize, boss_no: i32) {
        let guid = self.units[unit].guid as u32;
        let quest = match boss_no {
            6 => QUESTINT_FORGOTTEN_TOWER,
            0x1a | 0x1b | 0x1d => QUESTINT_BLACKENED_TEMPLE,
            0x24..=0x26 => QUESTINT_TERRORS_END,
            0x27 => QUESTINT_SEARCH_FOR_CAIN,
            0x2a => QUESTINT_SIEGE_ON_HAGGORATH,
            0x2b..=0x2d => QUESTINT_RITE_OF_PASSAGE,
            0x3c => QUESTINT_BETRAYAL_OF_HAGGORATH,
            _ => return,
        };
        if matches!(boss_no, 6 | 0x2a) {
            self.hooks.push((guid, PopulationHook::State(STATE_CORPSE_NOSELECT)));
        }
        self.hooks.push((guid, PopulationHook::QuestAttach(quest)));
    }

    /// Restore a minion in neutral mode with flags 0x62. Try radii -1 and 4, then a random position
    /// with warp checks. Initialize modifiers 1 through 4 followed by all nine saved slots without
    /// drawing a name seed.
    fn spawn_with_unique_modifiers(&mut self, room: usize, record: &InactiveSpawn) -> io::Result<Option<usize>> {
        self.passed_guid = Some(record.guid);
        let mut unit = self.create_monster(room, None, record.position, record.class, 1, -1, 0x62, None)?;
        if unit.is_none() {
            self.passed_guid = Some(record.guid);
            unit = self.create_monster(room, None, record.position, record.class, 1, 4, 0x62, None)?;
        }
        if unit.is_none()
            && let Some(at) = self.random_position(room, None, record.class, true)?
        {
            self.passed_guid = Some(record.guid);
            unit = self.create_monster(room, None, at, record.class, 1, -1, 0x62, None)?;
        }
        self.passed_guid = None;
        let Some(unit) = unit else {
            return Ok(None);
        };
        let data = self.spawn_data(unit);
        data.umods = record.umods;
        data.monster_type |= MONTYPE_MINION;
        for id in [1, 2, 3, 4].into_iter().chain(record.umods) {
            self.dispatch_umod_init(unit, id, false);
        }
        Ok(Some(unit))
    }

    /// Try 20 room-seed positions inside the room. Probe in neutral mode at radius -1 without
    /// checking warps.
    fn find_random_position(&mut self, room: usize, class: i32) -> io::Result<Option<[i32; 2]>> {
        let [x0, y0, x1, y1] = self.subtile_rect(room);
        let (left, top) = (x0 + 1, y0 + 1);
        let (width, height) = (x1 - x0 - 1, y1 - y0 - 1);
        for _ in 0..0x14 {
            let x = self.room_seed(room).draw_below(width) as i32 + left;
            let y = self.room_seed(room).draw_below(height) as i32 + top;
            if self.create_monster(room, None, [x, y], class, 1, -1, 1, None)?.is_some() {
                return Ok(Some([x, y]));
            }
        }
        Ok(None)
    }

    /// Scan rings of radii 1 through 49 in steps of two from -r up to but excluding r. Check a
    /// single cell or a box enlarged by two. The Y check uses the previous X step's room bounds but
    /// searches from the original room with the last X.
    fn find_free_coord_spiral(&mut self, room: usize, [ox, oy]: [i32; 2], size: i32, mask: u16) -> Option<(usize, [i32; 2])> {
        let mut coords = self.subtile_rect(room);
        let mut point_x = ox;
        let (mut neg, mut pos) = (-1, 1);
        loop {
            let mut dy = neg;
            while dy < pos {
                let y = oy + dy;
                let room_y = if y < coords[1] || y >= coords[3] { self.better(room, [point_x, y]) } else { Some(room) };
                if let Some(room_y) = room_y {
                    let mut dx = neg;
                    while dx < pos {
                        let x = ox + dx;
                        coords = self.subtile_rect(room_y);
                        point_x = x;
                        let room_x = if x < coords[0] || x >= coords[2] { self.better(room_y, [x, y]) } else { Some(room_y) };
                        if let Some(room_x) = room_x {
                            let n = size + 2;
                            let blocked = if n <= 1 {
                                match self.better(room_x, [x, y]) {
                                    Some(cell_room) => self.cell(cell_room, [x, y]) & mask,
                                    None => NO_ROOM,
                                }
                            } else {
                                let left = x - (n >> 1);
                                let bottom = y - (n >> 1);
                                self.check_box(room_x, [left, left - 1 + n, bottom, bottom - 1 + n], mask)
                            };
                            if blocked == 0 {
                                return Some((room_x, [x, y]));
                            }
                        }
                        dx += 2;
                    }
                }
                dy += 2;
            }
            neg -= 1;
            pos += 1;
            if neg <= -0x32 {
                return None;
            }
        }
    }

    fn room_seed(&mut self, room: usize) -> &mut Seed {
        &mut self.active_mut(room).expect("population on an active room").seed
    }

    // ------------------------------------------------------------------ collision

    /// Prefer this room, then the first nearby room containing the subtile.
    fn better_room(&self, room: usize, at: [i32; 2]) -> Option<usize> {
        if !self.combined {
            return self.stage.better_room(room, at);
        }
        if self.contains(room, at) {
            return Some(room);
        }
        // Only allocated neighbors participate. A room can already have tiles for a neighbor's
        // border without being on the act list.
        self.near[room].iter().copied().find(|&other| self.act.contains(&other) && self.contains(other, at))
    }

    pub(super) fn better(&mut self, room: usize, [x, y]: [i32; 2]) -> Option<usize> {
        let better = self.better_room(room, [x, y]);
        if better.is_none() {
            let level = self.wild_index(room).unwrap_or(0);
            let [x0, y0, x1, y1] = self.wild.get(level).map_or([0; 4], |level| level.rect);
            if !((x0..x1).contains(&x) && (y0..y1).contains(&y)) {
                self.foreign_probes += 1;
            }
        }
        better
    }

    fn cell_index(&self, room: usize, [x, y]: [i32; 2]) -> usize {
        let (origin, size, _) = self.geometry(room);
        ((y - origin[1] * 5) * (size[0] * 5) + (x - origin[0] * 5)) as usize
    }

    fn cell(&self, room: usize, at: [i32; 2]) -> u16 {
        let index = self.cell_index(room, at);
        self.active(room).expect("active").cells[index]
    }

    fn cell_mut(&mut self, room: usize, at: [i32; 2]) -> &mut u16 {
        let index = self.cell_index(room, at);
        &mut self.active_mut(room).expect("active").cells[index]
    }

    /// Return masked cell bits or the blocked sentinel outside available rooms.
    fn cell_or_invalid(&mut self, room: usize, at: [i32; 2], mask: u16) -> u16 {
        match self.better(room, at) {
            None => NO_ROOM,
            Some(better) => self.cell(better, at) & mask,
        }
    }

    /// Check the center and four cardinal neighbors across room edges.
    fn check_cross(&mut self, room: usize, [x, y]: [i32; 2], mask: u16) -> u16 {
        let Some(b) = self.better(room, [x, y]) else {
            return mask;
        };
        let [x0, y0, x1, y1] = self.subtile_rect(b);
        let (w, h) = (x1 - x0, y1 - y0);
        let edge = u8::from(x0 >= x)
            + 2 * u8::from(y0 >= y)
            + 4 * u8::from(x0 + w <= x + 1)
            + 8 * u8::from(y0 + h <= y + 1);
        if ![0, 1, 2, 3, 4, 6, 8, 9, 12].contains(&edge) {
            return mask;
        }
        let mut result = self.cell(b, [x, y]) & mask;
        for (dx, dy, bit) in [(-1, 0, 1), (0, -1, 2), (1, 0, 4), (0, 1, 8)] {
            let at = [x + dx, y + dy];
            result |= if edge & bit != 0 {
                self.cell_or_invalid(b, at, mask)
            } else {
                self.cell(b, at) & mask
            };
        }
        result
    }

    /// Clip `[left, right, bottom, top]` to the grid.
    fn adapt(&self, room: usize, [l, r, bottom, top]: [i32; 4]) -> Vec<[i32; 4]> {
        if bottom > top || l > r {
            return Vec::new();
        }
        let [_, _, x_max, y_max] = self.subtile_rect(room);
        let mut out = vec![[l, r, bottom, top]];
        if r >= x_max {
            out[0][1] = x_max - 1;
            out.push([x_max, r, out[0][2], out[0][3]]);
        }
        if top >= y_max {
            out[0][3] = y_max - 1;
            out.push([out[0][0], out[0][1], out[0][3] + 1, top]);
        }
        out
    }

    /// Collect collision bits across the rooms covered by the box.
    fn check_box(&mut self, room: usize, area: [i32; 4], mask: u16) -> u16 {
        let Some(b) = self.better(room, [area[0], area[2]]) else {
            return NO_ROOM;
        };
        let parts = self.adapt(b, area);
        let Some(&[l, r, bottom, top]) = parts.first() else {
            return NO_ROOM;
        };
        let mut result = 0;
        for y in bottom..=top {
            for x in l..=r {
                result |= self.cell(b, [x, y]) & mask;
            }
        }
        for &part in &parts[1..] {
            result |= self.check_box(b, part, mask);
        }
        result
    }

    /// Stamp collision bits across the rooms covered by the box.
    fn add_box(&mut self, room: usize, area: [i32; 4], flag: u16) {
        let Some(b) = self.better(room, [area[0], area[2]]) else {
            return;
        };
        let parts = self.adapt(b, area);
        let Some(&[l, r, bottom, top]) = parts.first() else {
            return;
        };
        for y in bottom..=top {
            for x in l..=r {
                *self.cell_mut(b, [x, y]) |= flag;
            }
        }
        for &part in &parts[1..] {
            self.add_box(b, part, flag);
        }
    }

    /// Set collision bits in the room containing the cell.
    fn set_cell(&mut self, room: usize, at: [i32; 2], flag: u16) {
        if let Some(b) = self.better(room, at) {
            *self.cell_mut(b, at) |= flag;
        }
    }

    fn vector_box([x, y]: [i32; 2], [vx, vy]: [i32; 2]) -> [i32; 4] {
        let l = x - (vx >> 1);
        let bottom = y - (vy >> 1);
        [l, l - 1 + vx, bottom, bottom - 1 + vy]
    }

    /// Test collision over a footprint centered at the given position.
    pub(super) fn check_vector(&mut self, room: usize, at: [i32; 2], size: [i32; 2], mask: u16) -> u16 {
        if size[0] <= 1 && size[1] <= 1 {
            return self.cell_or_invalid(room, at, mask);
        }
        self.check_box(room, Self::vector_box(at, size), mask)
    }

    /// Stamp collision over a footprint centered at the given position.
    fn add_vector(&mut self, room: usize, at: [i32; 2], size: [i32; 2], flag: u16) {
        if size == [1, 1] {
            self.set_cell(room, at, flag);
        } else {
            self.add_box(room, Self::vector_box(at, size), flag);
        }
    }

    /// From a room-seed start, find a floor with DT1 flag 2, a monster-free center and a clear
    /// neighbor three subtiles away (size 2, mask 0x1c09). Return (0, 0) on failure.
    fn find_diagonal(&mut self, room: usize) -> io::Result<[i32; 2]> {
        let stage = self.moor_index(room).ok_or_else(|| unsupported("FindDiagonalNonCollisionCoords in a town room"))?;
        let floors = self.stage.floor_tiles(stage);
        let count = floors.len() as u32;
        if count == 0 {
            return Ok([0, 0]);
        }
        if count == 1 {
            // The start index is raised to 1, which reads past the one-entry list.
            return Err(unsupported("FindDiagonalNonCollisionCoords over a single floor tile"));
        }
        let mut index = self.room_seed(room).draw_below(count as i32);
        if index == 0 {
            index = 1;
        }
        let stop = index - 1;
        while index != stop {
            let ([tx, ty], tile_flags) = floors[index as usize];
            if tile_flags & 2 != 0 {
                let centre = [tx * 5 + 3, ty * 5 + 3];
                if self.cell_or_invalid(room, centre, COLLIDE_MONSTER) == 0 {
                    for [dx, dy] in [[0, -3], [3, 0], [0, 3], [-3, 0]] {
                        if self.block_width(room, [centre[0] + dx, centre[1] + dy], 2, 0x1c09) == 0 {
                            return Ok(centre);
                        }
                    }
                }
            }
            index = (index + 1) % count;
        }
        Ok([0, 0])
    }

    /// Widths zero and one test one cell, two tests a cross and three tests a 3x3 box.
    fn block_width(&mut self, room: usize, [x, y]: [i32; 2], size: i32, mask: u16) -> u16 {
        match size {
            0 | 1 => self.cell_or_invalid(room, [x, y], mask),
            2 => self.check_cross(room, [x, y], mask),
            3 => self.check_box(room, [x - 1, x + 1, y - 1, y + 1], mask),
            _ => 0xffff,
        }
    }

    /// Apply or remove the pattern in each cell's containing room.
    fn apply_unit_collision(&mut self, room: usize, [x, y]: [i32; 2], pattern: i32, flag: u16, add: bool) {
        const CROSS: [(i32, i32); 5] = [(-1, 0), (0, 0), (1, 0), (0, -1), (0, 1)];
        let stamp = |s: &mut Self, at: [i32; 2], flag: u16| {
            if add {
                s.set_cell(room, at, flag);
            } else if let Some(b) = s.better_room(room, at) {
                *s.cell_mut(b, at) &= !flag;
            }
        };
        let marker = match pattern {
            PATTERN_SMALL_UNIT | PATTERN_BIG_UNIT => COLLIDE_UNIT_RELATED,
            PATTERN_SMALL_PET | PATTERN_BIG_PET => COLLIDE_PET,
            _ => 0,
        };
        match pattern {
            PATTERN_SMALL_UNIT | PATTERN_SMALL_PET | PATTERN_SMALL_NO_PRESENCE => {
                for (dx, dy) in CROSS {
                    stamp(self, [x + dx, y + dy], flag);
                }
                if marker != 0 {
                    stamp(self, [x, y], marker);
                }
            }
            PATTERN_BIG_UNIT | PATTERN_BIG_PET => {
                // Cover the 3x3 box around the position.
                if add {
                    self.add_box(room, [x - 1, x + 1, y - 1, y + 1], flag);
                } else {
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            stamp(self, [x + dx, y + dy], flag);
                        }
                    }
                }
                for (dx, dy) in CROSS {
                    stamp(self, [x + dx, y + dy], marker);
                }
            }
            _ => {}
        }
    }

    /// Remove the population stamp before the live area adds its own dynamic path collision.
    pub fn remove_unit_collision(&mut self, unit: usize) {
        let u = &self.units[unit];
        let Some((pattern, flag)) = u.monster.as_ref().map(|m| (m.pattern, m.collision_flag)) else { return };
        let (room, at) = (u.room, u.position);
        if self.active(room).is_some() {
            self.apply_unit_collision(room, at, pattern, flag, false);
        }
    }

    // ------------------------------------------------------------------ units

    /// Draw the unit seed before advancing the GUID counter for its type.
    fn next_guid(&mut self, slot: usize) -> i32 {
        let guid = match &self.shared_guids {
            Some(shared) => shared.next([crate::seed::streams::UnitType::Monster, crate::seed::streams::UnitType::Object, crate::seed::streams::UnitType::Tile][slot]) as i32,
            None => {
                let last = self.guids[slot];
                if last == -1 { 1 } else { last + 1 }
            }
        };
        self.guids[slot] = guid;
        guid
    }

    /// Room gold and monster equipment share the item counter.
    fn next_item_guid(&mut self) -> i32 {
        let guid = match &self.shared_guids {
            Some(shared) => shared.next(crate::seed::streams::UnitType::Item) as i32,
            None => {
                let last = self.item_guid;
                if last == -1 { 1 } else { last + 1 }
            }
        };
        self.item_guid = guid;
        guid
    }

    fn new_unit(&mut self, kind: i32, class: i32, position: [i32; 2], room: usize, mode: i32) -> usize {
        let (gl, gh) = self.game_seed.words();
        let seed = Seed::from_initial(self.game_seed.draw());
        let slot = match kind {
            MONSTER => 0,
            OBJECT => 1,
            _ => 2,
        };
        let guid = match self.passed_guid.take() {
            Some(guid) if kind == MONSTER => guid,
            _ => self.next_guid(slot),
        };
        let level = self.wild_index(room).map_or(1, |w| self.wild[w].id);
        self.pop_trace_line(format_args!(
            "unit frame={} type={kind} class={class} guid={guid} x={} y={} level={level} gs={gl:08x}:{gh:08x}",
            self.game_frame, position[0], position[1]
        ));
        // An object is placed once its init function has run (`place_object`).
        let placed = if kind == OBJECT { u32::MAX } else { self.next_placement() };
        self.units.push(PopulatedUnit {
            kind,
            class,
            position,
            room,
            guid,
            mode,
            initial_seed: seed.clone(),
            seed,
            monster: None,
            object: None,
            resurrect: false,
            placed,
        });
        self.units.len() - 1
    }

    fn next_placement(&mut self) -> u32 {
        self.placements += 1;
        self.placements
    }

    /// The object enters its room, after its init function and the units it created.
    fn place_object(&mut self, unit: usize) {
        self.units[unit].placed = self.next_placement();
    }

    fn reserve_equipment(&mut self, room: usize, class: i32, row: &MonsterRow, seed: &mut Seed) -> io::Result<InitEquipment> {
        let mut equipment = InitEquipment::default();
        if row.flags[3] & 1 == 0 {
            return Ok(equipment);
        }
        let Some(rows) = self.tables.equipment.for_class(class) else { return Ok(equipment) };
        let d = init_difficulty(class, self.difficulty);
        let level = if self.expansion && d > 0 && row.flags[0] & (4 | 0x40) == 0 {
            self.level_row(room).monster_levels[1][d]
        } else {
            row.level[d]
        };
        for row in EquipRow::eligible(&rows, level, true) {
            let Some(request) = row.select(seed, level) else { continue };
            equipment.draws += 1;
            if !self.tables.equipment.creatable(request.code, self.expansion) {
                continue;
            }
            if let Some(item) = equipment.item {
                if item.request.loc == request.loc {
                    continue;
                }
                return Err(unsupported("multiple on-init monster equipment locations"));
            }
            equipment.item = Some(ReservedItem {
                request,
                init_seed: self.game_seed.draw(),
                mod_seed: self.game_seed.draw(),
                guid: self.next_item_guid() as u32,
            });
        }
        Ok(equipment)
    }

    fn create_monster_unit(
        &mut self,
        class: i32,
        position: [i32; 2],
        room: usize,
        mode: i32,
        leader: Option<i32>,
    ) -> io::Result<usize> {
        let row = self.tables.monster(class)?.clone();
        if row.flags[3] & 2 == 0 {
            return Err(unsupported("Blood Moor monster class not enabled"));
        }
        let unit = self.new_unit(MONSTER, class, position, room, mode);
        let mut seed = self.units[unit].seed.clone();
        let field = self.init_spawn_count(room, class, &mut seed)?;
        // Roll the monster's appearance components.
        let components = match field.map(|f| self.region_mut(room).fields[f].packs) {
            Some(packs) if packs > 0 => Components::Pack(seed.draw_below(packs) as i32),
            _ => Components::Rolled(row.components.map(|count| seed.draw_below(count) as i32)),
        };
        if class == 0x137 || class == 0x138 {
            seed.draw_below(4);
        }
        let component_seed = seed.clone();
        // Roll hit points once over the inclusive range.
        seed.draw();
        // Pack decisions use the unit stream after stat initialization. Live setup replays
        // these rolls from the initial seed and owns the property list.
        if let Some(props) = &row.mon_props {
            props.roll(init_difficulty(class, self.difficulty), &mut seed, |_, _, _| {});
        }
        let equipment = self.reserve_equipment(room, class, &row, &mut seed)?;
        let containing = self.better_room(room, position);
        let dead = mode == 0 || mode == 12;
        let mut pattern = collision_pattern(&row, dead);
        self.apply_unit_collision(room, position, pattern, COLLIDE_MONSTER, true);
        let mut collision_flag = COLLIDE_MONSTER;
        // Monsters created dying or dead without deadCol lose their original collision. Switch to
        // pattern 5 and replace the old mask with 0x8000.
        if dead && !row.dead_col {
            self.apply_unit_collision(room, position, pattern, COLLIDE_MONSTER, false);
            pattern = PATTERN_SMALL_NO_PRESENCE;
            self.apply_unit_collision(room, position, pattern, COLLIDE_MONSTER, false);
            collision_flag = 0x8000;
            self.apply_unit_collision(room, position, pattern, collision_flag, true);
        }
        self.units[unit].seed = seed;
        self.units[unit].monster = Some(MonsterSpawn {
            creation_level: CreationLevel { id: self.level_id(room), equipment },
            containing,
            spawn_coord: None,
            component_seed,
            components,
            group_draws: 0,
            rolled_preset_delay: false,
            leader,
            source: if leader.is_some() {
                SpawnSource::Minion
            } else {
                SpawnSource::Leader
            },
            size_x: row.size_x,
            pattern,
            collision_flag,
            monster_type: 0,
            umods: [0; 9],
            name_seed: 0,
            super_unique: -1,
            owner: None,
            listed_by: None,
            ai_owner: None,
            map_ai: None,
            inits: Vec::new(),
            summoner: false,
        });
        Ok(unit)
    }

    /// Find the class in the room's region or append a new field for a multi-piece class.
    fn init_spawn_count(&mut self, room: usize, class: i32, seed: &mut Seed) -> io::Result<Option<usize>> {
        if [0xc3, 0xc4, 0x126, 0x128].contains(&class) {
            return Ok(None);
        }
        let tables = self.tables.clone();
        let region = self.region_mut(room);
        if let Some(index) = region.fields.iter().position(|f| f.class == class) {
            return Ok(Some(index));
        }
        if region.fields.len() >= 13 {
            return Ok(None);
        }
        let row = tables.monster(class)?;
        if row.pieces > 2 {
            let mut field = RegionField::new(class, 0);
            roll_champion_pack(seed, &mut field, row, 3);
            region.fields.push(field);
            return Ok(Some(region.fields.len() - 1));
        }
        Ok(None)
    }

    /// Once the trap class is known, one control draw chooses one or two spawn attempts. Return the
    /// units successfully placed at the object.
    pub fn spawn_random_monsters(&mut self, room: usize, at: [i32; 2], class: i32) -> io::Result<Vec<usize>> {
        let roll = self.control.draw();
        let count = (roll & 1) + 1;
        let mut created = Vec::new();
        if class < 0 || class as usize >= self.tables.monsters.len() {
            return Ok(created);
        }
        for _ in 0..count {
            if let Some(unit) = self.spawn_monster_from_object(room, at, class)? {
                created.push(unit);
            }
        }
        Ok(created)
    }

    /// Skip unknown classes and class 0xea in Act I. Resolve the local variant and try Skill 1 mode
    /// at radii -1, 1 and 3 until placement succeeds.
    pub fn spawn_monster_from_object(&mut self, room: usize, at: [i32; 2], class: i32) -> io::Result<Option<usize>> {
        if class < 0 || class as usize >= self.tables.monsters.len() {
            return Ok(None);
        }
        let level = self.level_id(room);
        if class == TRAP_SKELETON_CLASS && crate::quest_ids::act_of_level(level) == 0 {
            return Ok(None);
        }
        // A monster needs a populated level.
        if self.populated_level(room) == 0 {
            return Ok(None);
        }
        let base = self.tables.level_monster(level, class);
        for radius in [-1, 1, 3] {
            if let Some(unit) = self.create_monster(room, None, at, base, MODE_SKILL1, radius, 0, None)? {
                return Ok(Some(unit));
            }
        }
        Ok(None)
    }

    /// Place a unique pack without restricting it to a coordinate region.
    pub fn spawn_room_unique_pack(&mut self, room: usize, class: i32, champion: bool) -> io::Result<Option<usize>> {
        self.spawn_unique_pack(room, None, class, champion)
    }

    /// Test the class's animation mode bit.
    pub fn monster_mode_flag(&self, class: i32, bit: usize) -> bool {
        self.tables.mode_flag(class, bit)
    }

    /// Try neutral mode at the object with radius -1 and flags 0x88. On failure, spiral for a free
    /// cell under 0x3f11 and retry there at radius 3 with flags 8.
    pub fn spawn_monster_at_object(&mut self, room: usize, at: [i32; 2], class: i32) -> io::Result<Option<usize>> {
        if let Some(unit) = self.create_monster(room, None, at, class, MODE_NEUTRAL, -1, 0x88, None)? {
            return Ok(Some(unit));
        }
        let Some((free, point)) = self.find_free_coord_spiral(room, at, 0, 0x3f11) else { return Ok(None) };
        self.create_monster(free, None, point, class, MODE_NEUTRAL, 3, 8, None)
    }

    /// Resolve the extra footprint's room independently, even when the main collision check
    /// may be bypassed. A nest can be inside the room while its exit crosses the boundary.
    fn has_spawn_clearance(&mut self, room: usize, base: i32, at: [i32; 2]) -> bool {
        let Some((point, mask)) = spawn_clearance(base, self.tables.monsters.len() as i32, at, true) else {
            return true;
        };
        self.better(room, point).is_some_and(|target| self.check_cross(target, point, mask) == 0)
    }

    /// Return `Ok(None)` when no position fits. Probe mode (flag 1) returns `Some(usize::MAX)`
    /// without creating a unit.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_monster(
        &mut self,
        room: usize,
        coord: Option<Coord>,
        [x, y]: [i32; 2],
        class: i32,
        mode: i32,
        radius: i32,
        flags: u32,
        leader: Option<usize>,
    ) -> io::Result<Option<usize>> {
        let row = self.tables.monster(class)?.clone();
        let mask: u16 = match row.spawn_collision {
            1 => 0x1c0,
            2 => 0x3f11,
            3 => 0,
            _ => 0x3c01,
        };
        let rect = coord.map_or_else(|| self.subtile_rect(room), |coord| coord.rect);
        let (mut step, max) = if radius < 0 { (0, 0) } else { (3, radius * 3) };
        let mut spawn = [0, 0];
        let mut spawn_room = room;
        if row.spawn_collision == 1 && !(0x102..=0x107).contains(&class) && class != 0x99 {
            // Resolve the containing room even when the diagonal search returns (0, 0).
            spawn = self.find_diagonal(room)?;
            match self.better(room, spawn) {
                Some(better) => spawn_room = better,
                None => return Ok(None),
            }
        } else if step > max {
            return Ok(None);
        } else {
        'rings: loop {
            let seed = self.room_seed(room);
            let odd = seed.draw() & 1 == 0;
            let (mut ox, mut oy) = if !odd {
                (step, seed.draw_below(step) as i32)
            } else {
                (seed.draw_below(step) as i32, step)
            };
            let (mut ddy, mut ddx) = (i32::from(odd), i32::from(!odd));
            if seed.draw() & 1 != 0 {
                ox = -ox;
            }
            if seed.draw() & 1 != 0 {
                oy = -oy;
            }
            let (mut px, mut py) = (x + ox, y + oy);
            let left = x - step;
            let x_max = left + 2 * step;
            let top = y - step;
            let bottom = top + 2 * step;
            for _ in 0..if step != 0 { step * 8 } else { 1 } {
                if px == left && py == top {
                    (ddy, ddx) = (1, 0);
                }
                if px == x_max {
                    if py == top {
                        (ddy, ddx) = (0, 1);
                    }
                    if py == bottom {
                        (ddy, ddx) = (-1, 0);
                    }
                }
                if px == left {
                    if py == bottom {
                        (ddy, ddx) = (0, -1);
                    }
                    if py == top && px == x_max && py == bottom {
                        (ddy, ddx) = (0, 0);
                    }
                }
                py += ddx;
                px += ddy;
                // Require the position to lie in the rectangle and match its region index when
                // supplied.
                if (rect[0]..rect[2]).contains(&px)
                    && (rect[1]..rect[3]).contains(&py)
                    && coord.is_none_or(|coord| self.grid_index(room, [px, py]) == coord.index)
                    && self.has_spawn_clearance(room, row.base, [px, py])
                    && (self.block_width(room, [px, py], row.size_x, mask) == 0 || flags & 0x80 != 0)
                {
                    spawn = [px, py];
                    break 'rings;
                }
            }
            step += 3;
            if step > max {
                break;
            }
        }
        }
        if spawn[0] == 0 || spawn[1] == 0 {
            return Ok(None);
        }
        if flags & 1 != 0 {
            return Ok(Some(usize::MAX));
        }
        let room = spawn_room;
        // Pack members inherit the supplied rectangle even if placement found a different one.
        let vision = match coord {
            Some(entry) => Some(entry),
            None => self.coord_at_subtile(room, spawn)?,
        };
        let leader_guid = leader.map(|l| self.units[l].guid);
        let unit = self.create_monster_unit(class, spawn, room, mode, leader_guid)?;
        self.spawn_data(unit).spawn_coord = vision.map(|entry| entry.slot);
        // Mark summoners with bit 2 instead of counting their spawn.
        if flags & 8 == 0 && row.flags[2] & 4 == 0 {
            self.region_mut(room).spawn_count += 1;
        } else if let Some(monster) = self.units[unit].monster.as_mut() {
            monster.summoner = true;
        }
        if flags & 2 == 0 {
            self.apply_special_umods(unit, class);
        }
        self.on_create_attach_quests(unit, class);
        if flags & 0x40 == 0 {
            self.spawn_minion_group(unit, room, flags)?;
        }
        Ok(Some(unit))
    }

    /// MonStats `BaseId` of a class (the class itself outside the table).
    fn base_id(&self, class: i32) -> i32 {
        self.tables.monster(class).map_or(class, |row| row.base)
    }

    /// Optionally mark the monster unique, then initialize the modifier in the first of nine free
    /// slots. Skip initialization if the list is full.
    fn init_umods(&mut self, unit: usize, id: u8, init_type: bool) {
        if init_type {
            self.set_unique_monster_type(unit);
        }
        let data = self.spawn_data(unit);
        let Some(slot) = data.umods.iter().position(|&u| u == 0) else { return };
        data.umods[slot] = id;
        self.dispatch_umod_init(unit, id, init_type);
    }

    /// Apply fixed modifiers for specific base classes.
    fn apply_special_umods(&mut self, unit: usize, class: i32) {
        let base = self.base_id(class);
        if base < 0 || base as usize >= self.tables.monsters.len() {
            return;
        }
        match base {
            0x18 => self.init_umods(unit, 0xd, false),
            0x5b => self.init_umods(unit, 0x14, false),
            0x60 => self.init_umods(unit, 10, false),
            0xd3 => {
                self.init_umods(unit, 0xb, false);
                self.init_umods(unit, 0x16, true);
            }
            0x146..=0x14a | 0x162 => self.init_umods(unit, 0xe, false),
            0x154..=0x157 => self.init_umods(unit, 0xf, false),
            0x1cd => self.init_umods(unit, 0x21, false),
            0x1b4 => self.init_umods(unit, 0x22, false),
            0x1f5 => self.init_umods(unit, 0x23, false),
            0x21c..=0x21e => self.init_umods(unit, 0x16, true),
            _ => {}
        }
    }

    /// Base class determines quest hooks, flags, equipment and immediate modifiers. Nightmare and
    /// Hell clones 0x2c0 through 0x2c5 get extra modifiers in place of the quest.
    fn on_create_attach_quests(&mut self, unit: usize, class: i32) {
        use crate::quest_ids::int;
        let guid = self.units[unit].guid as u32;
        let size = self.tables.monsters.len() as i32;
        let mut base = if (0..size).contains(&class) { self.base_id(class) } else { class };
        if !(0..size).contains(&base) {
            base = -1;
        }
        let quest = |p: &mut Self, q: u8| p.hooks.push((guid, PopulationHook::QuestAttach(i32::from(q))));
        // Apply the extra boss modifiers.
        let uber = |p: &mut Self, raw: u8| {
            p.init_umods(unit, raw, true);
            p.init_umods(unit, 8, true);
            p.init_umods(unit, 6, true);
        };
        if base > 0x1b2 {
            match base {
                0x20e => {
                    quest(self, int::BETRAYAL);
                    self.init_umods(unit, 0x16, true);
                }
                0x21c => self.hooks.push((guid, PopulationHook::EquipFromClassTable)),
                0x220 if class != 0x2c5 => {
                    quest(self, int::EVE);
                    self.init_umods(unit, 0x16, true);
                }
                0x220 => {
                    self.init_umods(unit, 0x16, true);
                    uber(self, 0x12);
                }
                _ => {}
            }
            return;
        }
        match base {
            PRISON_DOOR => quest(self, int::RESCUE),
            0xd3 if class != 0x2c4 => {
                quest(self, int::TOMBS);
                quest(self, int::STAFF);
            }
            0xd3 => {
                self.init_umods(unit, 6, true);
                self.init_umods(unit, 0x12, true);
            }
            0xaf => self.hooks.push((guid, PopulationHook::A2Q4MonsterCreate(if size <= 0xaf { -1 } else { 0xaf }))),
            0xfa => {
                quest(self, int::SUMMONER);
                self.hooks.push((guid, PopulationHook::Summoner));
            }
            0xf3 if class != 0x2c1 => {
                self.init_umods(unit, 0x16, true);
                quest(self, int::TERRORS_END);
            }
            0xf3 => uber(self, 0x16),
            0x16e => {
                quest(self, int::TEMPLE);
                self.hooks.push((guid, PopulationHook::NoTreasure));
                self.init_umods(unit, 0x16, true);
            }
            0x192 => self.init_umods(unit, 0x16, true),
            0x154..=0x157 => self.hooks.push((guid, PopulationHook::NoTreasure)),
            0xf2 if class == 0x2c0 => {
                self.init_umods(unit, 0x16, true);
                self.init_umods(unit, 0x1e, true);
                uber(self, 0x11);
            }
            0xf2 => {
                quest(self, int::GUARDIAN);
                self.init_umods(unit, 0x16, true);
            }
            0x9c if class != 0x2c3 => {
                self.init_umods(unit, 0x16, true);
                quest(self, int::ANDARIEL);
            }
            0x9c => {
                self.init_umods(unit, 0x17, true);
                self.init_umods(unit, 6, true);
                self.init_umods(unit, 0x1d, true);
            }
            0x199 => quest(self, int::FORGE),
            0x100 if class != 0x2c2 => {
                self.init_umods(unit, 0x16, true);
                quest(self, int::FALLEN_ANGEL);
            }
            0x100 => {
                self.init_umods(unit, 6, true);
                self.init_umods(unit, 0x12, true);
            }
            0x197 => quest(self, int::BLADE),
            0xe5 => quest(self, int::RADAMENT),
            0x10b => {
                self.init_umods(unit, 0xc, true);
                self.init_umods(unit, 0x16, true);
                quest(self, int::BURIAL);
                self.hooks.push((guid, PopulationHook::State(STATE_CORPSE_NOSELECT)));
            }
            0x11c => {
                self.init_umods(unit, 0x17, true);
                self.init_umods(unit, 0x16, true);
            }
            0x124 => self.init_umods(unit, 0x1f, false),
            _ => {}
        }
    }

    // Count only draws after initialization, even if a follower can't be placed.
    fn group_draw(&mut self, unit: usize, bound: i32) -> i32 {
        debug_assert!(bound > 0);
        self.spawn_data(unit).group_draws += 1;
        self.units[unit].seed.draw_below(bound) as i32
    }

    fn party_size(&mut self, unit: usize, [min, max]: [i32; 2]) -> i32 {
        // A fixed party skips its roll. A fixed group still rolls with a bound of one.
        if min >= max { min } else { min + self.group_draw(unit, max - min + 1) }
    }

    /// Spawn a minion group using the leader's creation flags.
    fn spawn_minion_group(&mut self, unit: usize, room: usize, flags: u32) -> io::Result<()> {
        let row = self.tables.monster(self.units[unit].class)?.clone();
        let [m1, m2] = row.minions;
        if m1 < 0 {
            return Ok(());
        }
        if row.base == 0x105 {
            // Set self-ownership before placing the first minion class in a pattern of the rolled
            // party size.
            let guid = self.units[unit].guid as u32;
            self.assign_minion_owner(unit, guid, true, row.flags[0] & 0x20 != 0);
            let count = self.party_size(unit, row.party);
            let pattern = (!(flags >> 2) & 1) as usize;
            self.spawn_minions_by_pattern(unit, m1, count, pattern, 0x40)?;
            return Ok(());
        }
        // SetBoss (byte 0 bit 4) makes the leader its own owner. Bit 5 controls boss transfer. Each
        // minion joins the leader's list.
        let set_boss = row.flags[0] & 0x10 != 0;
        let guid = self.units[unit].guid as u32;
        if set_boss {
            self.assign_minion_owner(unit, guid, true, row.flags[0] & 0x20 != 0);
        }
        let party = self.party_size(unit, row.party);
        let position = self.units[unit].position;
        for k in 0..party {
            let class = if m2 < 0 || k % 2 == 0 { m1 } else { m2 };
            let minion = self.create_monster(room, None, position, class, 1, 4, 0x40, Some(unit))?;
            if set_boss && let Some(minion) = minion.filter(|&m| m != usize::MAX) {
                self.assign_minion_owner(minion, guid, false, false);
                self.spawn_data(minion).listed_by = Some(guid);
            }
        }
        Ok(())
    }

    /// Start at seed modulo six and step by five modulo six through the pattern. Try each offset at
    /// radius -1 and attach successful minions to the leader.
    fn spawn_minions_by_pattern(&mut self, unit: usize, class: i32, count: i32, pattern: usize, flags: u32) -> io::Result<()> {
        const PATTERN: [[i32; 2]; 12] = [
            [-1, -4], [1, 4], [1, -3], [-1, 3], [0, 2], [0, -2],
            [-3, -1], [3, 1], [2, -1], [-2, 1], [1, 0], [-1, 0],
        ];
        let pattern = if pattern > 2 { 0 } else { pattern };
        let (room, [x, y], guid) = (self.units[unit].room, self.units[unit].position, self.units[unit].guid as u32);
        let mut slot = self.group_draw(unit, 6) as usize;
        for _ in 0..count.max(0) {
            let [dx, dy] = *PATTERN
                .get(pattern * 6 + slot)
                .ok_or_else(|| unsupported("SpawnMinions_ByPattern pattern 2"))?;
            slot = (slot + 5) % 6;
            if let Some(minion) = self.create_monster(room, None, [x + dx, y + dy], class, 1, -1, flags, None)?.filter(|&m| m != usize::MAX) {
                self.assign_minion_owner(minion, guid, false, false);
                self.spawn_data(minion).listed_by = Some(guid);
            }
        }
        Ok(())
    }

    /// Check proximity to level warps and the act spawn point of type 0xb.
    fn warp_near(&mut self, room: usize, [x, y]: [i32; 2]) -> io::Result<bool> {
        let w = self.wild_of(room)?;
        let dist = self.tables.levels[self.wild[w].id as usize].warp_dist;
        if self.wild[w]
            .warp_coords
            .iter()
            .any(|&[wx, wy]| (y - wy) * (y - wy) + (x - wx) * (x - wx) < dist)
        {
            return Ok(true);
        }
        let Some([ax, ay]) = self.act_spawn_location(w)? else {
            return Ok(false);
        };
        Ok((y - ay) * (y - ay) + (x - ax) * (x - ax) < dist)
    }

    /// Positive coordinates of the type 0xb act spawn point in subtiles.
    fn act_spawn_location(&mut self, w: usize) -> io::Result<Option<[i32; 2]>> {
        let [x, y] = if self.uses_preset_spawns(w) {
            let Some((room, tile)) = self.preset_spawn_location(w, 0xb)? else { return Ok(None) };
            self.init_room_ex(room)?;
            tile
        } else {
            self.find_spawn_location(w)?.1
        };
        Ok((x > 0 && y > 0).then_some([x * 5, y * 5]))
    }

    /// Share the generated marker lists and start a per-game stream for each level.
    pub fn set_level_spawn_points(&mut self, points: Arc<BTreeMap<i32, (Vec<[i32; 3]>, Seed)>>) {
        self.level_seeds = points.iter().map(|(&id, (_, seed))| (id, seed.clone())).collect();
        self.level_spawn_points = points;
    }

    #[cfg(feature = "test-support")]
    pub fn level_spawn_seed(&self, level: i32) -> &Seed {
        &self.level_seeds[&level]
    }

    pub fn uses_preset_spawns(&self, w: usize) -> bool {
        self.level_positions.get(self.wild[w].id as usize).copied().unwrap_or(0) != 0
    }

    /// Check for an explicit arrival marker without spending a spawn selection draw.
    pub fn has_preset_spawn(&self, level: i32, spawn_type: i32) -> bool {
        self.level_spawn_points.get(&level).is_some_and(|(points, _)| points.iter().any(|point| point[2] == spawn_type))
    }

    /// Select a marker on each lookup, drawing even for one match. A missing type uses
    /// the first marker without a draw. The caller initializes the selected room.
    pub fn preset_spawn_location(&mut self, w: usize, spawn_type: i32) -> io::Result<Option<(usize, [i32; 2])>> {
        let level = &self.wild[w];
        let Some((points, _)) = self.level_spawn_points.get(&level.id) else { return Ok(None) };
        let Some(first) = points.first() else { return Ok(None) };
        let wanted = SPAWN_GROUPS.get(spawn_type as usize).ok_or_else(|| io::Error::other("invalid preset spawn type"))?;
        let mut matches = points.iter().filter(|&&[_, _, kind]| {
            kind == spawn_type || (wanted.0 && SPAWN_GROUPS.get(kind as usize).is_some_and(|group| group.1 == wanted.1))
        });
        let count = matches.clone().count();
        let &[x, y, _] = if count == 0 {
            first
        } else {
            let seed = self.level_seeds.get_mut(&level.id).expect("level seed");
            matches.nth(seed.draw_below(count as i32) as usize).expect("matching marker")
        };
        let room = level.rooms.clone()
            .find(|&index| {
                let r = &self.stage.rooms[index];
                (r.origin[0]..r.origin[0] + r.size[0]).contains(&x) && (r.origin[1]..r.origin[1] + r.size[1]).contains(&y)
            })
            .ok_or_else(|| unsupported(format!("preset spawn point [{x}, {y}] outside level {} rooms", level.id)))?;
        Ok(Some((self.town.len() + room, [x, y])))
    }

    /// With LevelDefs Position zero, prefer the first waypoint room, then the first room with a
    /// warp Vis bit. Initialize the chosen room and use its waypoint or center. Return the world
    /// room index and tile position.
    pub(crate) fn find_spawn_location(&mut self, w: usize) -> io::Result<(usize, [i32; 2])> {
        let (room, waypoint) = self.spawn_room(w)?;
        self.init_room_ex(room)?;
        let at = self.spawn_position(room, waypoint)?;
        Ok((room, at))
    }

    /// Select the world room index and report whether it holds a waypoint. Initialize the room
    /// before calling [`Self::spawn_position`].
    pub fn spawn_room(&self, w: usize) -> io::Result<(usize, bool)> {
        let level = self.wild.get(w).ok_or_else(|| unsupported("no such generated level"))?;
        let rooms = &self.stage.rooms[level.rooms.clone()];
        if let Some(k) = rooms.iter().position(|r| r.flags & 0x30000 != 0) {
            return Ok((self.town.len() + level.rooms.start + k, true));
        }
        if let Some(k) = rooms.iter().position(|r| vis_warp(r.flags, &r.level_warps)) {
            return Ok((self.town.len() + level.rooms.start + k, false));
        }
        // Use the level center minus two tiles on each axis, then the fallback room.
        if !rooms.is_empty() {
            let min_x = rooms.iter().map(|r| r.origin[0]).min().unwrap_or(0);
            let min_y = rooms.iter().map(|r| r.origin[1]).min().unwrap_or(0);
            let max_x = rooms.iter().map(|r| r.origin[0] + r.size[0]).max().unwrap_or(0);
            let max_y = rooms.iter().map(|r| r.origin[1] + r.size[1]).max().unwrap_or(0);
            let cx = (max_x - min_x) / 2 - 2 + min_x;
            let cy = (max_y - min_y) / 2 - 2 + min_y;
            let k = rooms
                .iter()
                .position(|r| {
                    cx >= r.origin[0]
                        && cx < r.origin[0] + r.size[0]
                        && cy >= r.origin[1]
                        && cy < r.origin[1] + r.size[1]
                })
                .unwrap_or(0);
            return Ok((self.town.len() + level.rooms.start + k, false));
        }
        Err(unsupported(format!("level {} has no rooms for spawn location", level.id)))
    }

    /// Use the first waypoint object below class 0x23d with subclass bit 0x40. Convert room
    /// subtiles to world tiles or fall back to the room center.
    pub fn spawn_position(&self, room: usize, waypoint: bool) -> io::Result<[i32; 2]> {
        let stage = self.moor_index(room).ok_or_else(|| unsupported("spawn position in a town room"))?;
        let r = &self.stage.rooms[stage];
        if waypoint {
            for unit in r.units.iter().chain(&r.preset_units) {
                if unit[0] == OBJECT && unit[1] < 0x23d && self.tables.object(unit[1])?.sub_class & 0x40 != 0 {
                    return Ok([unit[3] / 5 + r.origin[0], unit[4] / 5 + r.origin[1]]);
                }
            }
        }
        Ok([r.size[0] / 2 + r.origin[0], r.size[1] / 2 + r.origin[1]])
    }

    /// Find the first town room with waypoint flags (0x30000), then its first object below class
    /// 0x23d with subclass bit 0x40. A missing room returns `None`. A missing tile leaves the
    /// coordinates at -1.
    pub fn town_waypoint_room(&self) -> io::Result<Option<(usize, Option<[i32; 2]>)>> {
        let Some(room) = self.town.iter().position(|r| r.flags & 0x30000 != 0) else { return Ok(None) };
        let r = &self.town[room];
        for unit in r.tile_units.iter().chain(&r.presets) {
            if unit[0] == OBJECT && unit[1] < 0x23d && self.tables.object(unit[1])?.sub_class & 0x40 != 0 {
                return Ok(Some((room, Some([unit[3] / 5 + r.origin[0], unit[4] / 5 + r.origin[1]]))));
            }
        }
        Ok(Some((room, None)))
    }

    /// Activate a stage room during population.
    fn init_room_ex(&mut self, index: usize) -> io::Result<()> {
        if !self.act.contains(&index) {
            self.activate(index)?;
            self.external.push(index);
        }
        self.set_near_initialized(index);
        Ok(())
    }

    /// Check the first random position of a single-region room without moving its stream.
    #[cfg(feature = "test-support")]
    pub fn pack_room_for_test(&mut self, room: usize, mut seed: Seed) -> io::Result<bool> {
        if self.coord_entries(room)?.len() != 1 {
            return Ok(false);
        }
        let [l, t, r, b] = self.subtile_rect(room);
        let x = l + 1 + seed.draw_below(r - l - 1) as i32;
        let y = t + 1 + seed.draw_below(b - t - 1) as i32;
        Ok(!self.warp_near(room, [x, y])?)
    }

    /// Place one ordinary group in a single-region room without a density or roster draw.
    #[cfg(feature = "test-support")]
    pub fn spawn_group_for_test(&mut self, room: usize, class: i32) -> io::Result<Option<usize>> {
        let [min, max] = self.tables.monster(class)?.group;
        let coord = Coord::new(room, 0, self.coord_entries(room)?[0]);
        self.spawn_with_minions(room, coord, min, max, class)
    }

    /// Find a position clear of warps for a monster and its minions.
    fn spawn_with_minions(
        &mut self,
        room: usize,
        coord: Coord,
        min: i32,
        max: i32,
        class: i32,
    ) -> io::Result<Option<usize>> {
        if min == 0 || max == 0 || max < min {
            return Ok(None);
        }
        let Some(position) = self.random_monster_position(room, coord, class)? else {
            return Ok(None);
        };
        let Some(unit) = self.create_monster(room, Some(coord), position, class, 1, -1, 0, None)? else {
            return Ok(None);
        };
        let count = self.group_draw(unit, max - min + 1) + min - 1;
        // Place group members relative to the leader's room and position.
        let (at, leader_room) = (self.units[unit].position, self.units[unit].room);
        for _ in 0..count {
            self.create_monster(leader_room, Some(coord), at, class, 1, 3, 0, Some(unit))?;
        }
        Ok(Some(unit))
    }

    /// Try up to 20 positions in the region, rejecting warp proximity and failed probes.
    fn random_monster_position(&mut self, room: usize, coord: Coord, class: i32) -> io::Result<Option<[i32; 2]>> {
        self.random_position(room, Some(coord), class, true)
    }

    /// Draw up to 20 positions on the room seed, starting one tile inside the room or region. Check
    /// warps when requested and probe each candidate before spawning.
    fn random_position(&mut self, room: usize, coord: Option<Coord>, class: i32, warp_check: bool) -> io::Result<Option<[i32; 2]>> {
        let [l, t, r, b] = coord.map_or_else(|| self.subtile_rect(room), |coord| coord.rect);
        let (left, top) = (l + 1, t + 1);
        let (w, h) = (r - left, b - top);
        for _ in 0..20 {
            let px = self.room_seed(room).draw_below(w) as i32 + left;
            let py = self.room_seed(room).draw_below(h) as i32 + top;
            if warp_check && self.warp_near(room, [px, py])? {
                continue;
            }
            if coord.is_some_and(|coord| self.grid_index(room, [px, py]) != coord.index) {
                continue;
            }
            if self.create_monster(room, coord, [px, py], class, 1, -1, 1, None)?.is_some() {
                return Ok(Some([px, py]));
            }
        }
        Ok(None)
    }

    /// Spawn a SuperUnique once per game unless Stacks permits repeats. AutoPos searches the room.
    /// Try radii -1 and 5, record the boss number and apply the row's modifiers except 0x18. Handle
    /// special cases in [`Self::super_unique_specials`], defaulting to modifier 0x16. Repeat Aura
    /// Enchanted when the row contains 0x1e.
    pub fn spawn_super_unique(&mut self, room: usize, at: [i32; 2], id: i32) -> io::Result<Option<usize>> {
        if self.difficulty >= 3 {
            return Ok(None);
        }
        let Some(row) = usize::try_from(id).ok().and_then(|i| self.tables.super_uniques.get(i)).cloned() else {
            return Ok(None);
        };
        if row.class < 0 || (!row.stacks && self.boss_flags[id as usize]) {
            return Ok(None);
        }
        if self.diablo_clone.claim_spawn() {
            return self.spawn_diablo_clone(room, at, id, row.auto_pos);
        }
        let at = if row.auto_pos {
            match self.random_position(room, None, row.class, false)? {
                Some(at) => at,
                None => return Ok(None),
            }
        } else {
            at
        };
        let mut unit = self.create_monster(room, None, at, row.class, 1, -1, 0x40, None)?;
        if unit.is_none() {
            unit = self.create_monster(room, None, at, row.class, 1, 5, 0x40, None)?;
        }
        let Some(unit) = unit else {
            return Ok(None);
        };
        self.set_unique_monster_type(unit);
        // The leader starts as its own owner.
        self.assign_minion_owner(unit, self.units[unit].guid as u32, true, false);
        self.boss_flags[id as usize] = true;
        let umod_cap = self.tables.umods.len().max(256);
        let data = self.spawn_data(unit);
        data.monster_type |= MONTYPE_BIT0 | MONTYPE_SUPERUNIQUE;
        data.super_unique = id;
        let mut slot = data.umods.iter().position(|&u| u == 0).unwrap_or(9);
        if slot >= 5 {
            return Ok(Some(unit));
        }
        let mut used = vec![false; umod_cap];
        let mut aura = false;
        for &umod in &row.mods {
            if umod == 0 {
                break;
            }
            aura |= umod == 0x1e;
            if umod != 0x18 {
                data.umods[slot] = umod as u8;
                if let Some(flag) = used.get_mut(umod as usize) {
                    *flag = true;
                }
                slot += 1;
            }
        }
        // Roll one additional modifier in Nightmare and two in Hell.
        let diff = usize::from(self.difficulty);
        if diff > 0 {
            let class = self.units[unit].class;
            for _ in 0..diff {
                if slot >= 9 {
                    break;
                }
                let tables = self.tables.clone();
                let rolled = tables.pick_umod(&mut self.units[unit].seed, class, self.difficulty, self.expansion, false, &used);
                if rolled == 0 {
                    break;
                }
                self.spawn_data(unit).umods[slot] = rolled as u8;
                slot += 1;
                if let Some(flag) = used.get_mut(rolled) {
                    *flag = true;
                }
            }
        }
        let [mut min, mut max] = row.group;
        if min != 0 && max != 0 {
            min += i32::from(self.difficulty);
            max += i32::from(self.difficulty);
        }
        self.apply_enchantments(None, unit, true, min, max)?;
        if aura {
            // Repeat Aura Enchanted after the other enchantments.
            self.dispatch_umod_init(unit, AURA_ENCHANTED, true);
        }
        self.super_unique_specials(unit, row.hc_idx)?;
        self.init_umods(unit, 0x16, true);
        Ok(Some(unit))
    }

    /// The armed Diablo Clone event takes the place of SuperUnique `id`: the clone, a plain
    /// monster of its own MonStats row without the SuperUnique's mods, minions or quest attach,
    /// stands where the SuperUnique would, and the SuperUnique counts as spawned. Without a
    /// place neither spawns and the event stays armed for the next SuperUnique.
    fn spawn_diablo_clone(&mut self, room: usize, at: [i32; 2], id: i32, auto_pos: bool) -> io::Result<Option<usize>> {
        let at = if auto_pos { self.random_position(room, None, DIABLO_CLONE, false)? } else { Some(at) };
        let mut unit = None;
        if let Some(at) = at {
            unit = self.create_monster(room, None, at, DIABLO_CLONE, 1, -1, 0x40, None)?;
            if unit.is_none() {
                unit = self.create_monster(room, None, at, DIABLO_CLONE, 1, 5, 0x40, None)?;
            }
        }
        match unit {
            Some(unit) => {
                self.boss_flags[id as usize] = true;
                Ok(Some(unit))
            }
            None => {
                self.diablo_clone.release_spawn();
                Ok(None)
            }
        }
    }

    /// Handle boss-specific effects before the default 0x16 modifier. Queue quests, states and AI
    /// changes, but spawn minions immediately.
    fn super_unique_specials(&mut self, unit: usize, hc_idx: i32) -> io::Result<()> {
        let guid = self.units[unit].guid as u32;
        match hc_idx {
            6 => {
                self.hooks.push((guid, PopulationHook::State(STATE_CORPSE_NOSELECT)));
                self.hooks.push((guid, PopulationHook::QuestAttach(QUESTINT_FORGOTTEN_TOWER)));
                self.hooks.push((guid, PopulationHook::AttachAi(0xd)));
            }
            0x1a | 0x1b | 0x1d => {
                self.hooks.push((guid, PopulationHook::QuestAttach(QUESTINT_BLACKENED_TEMPLE)));
                self.hooks.push((guid, PopulationHook::UniqueSpawned));
            }
            0x24..=0x26 => self.hooks.push((guid, PopulationHook::QuestAttach(QUESTINT_TERRORS_END))),
            0x27 => self.hooks.push((guid, PopulationHook::QuestAttach(QUESTINT_SEARCH_FOR_CAIN))),
            10 => {
                let count = self.units[unit].seed.draw_below(5) as i32 + 2;
                for _ in 0..count {
                    self.spawn_at_unit(unit, 4, 4, 0x40)?;
                }
                for class in [0x114, 0x17e, 0x181, 0x185] {
                    self.spawn_at_unit(unit, class, 4, 0x40)?;
                }
            }
            0x2a => {
                self.spawn_minions_by_slot(unit, 0x1c5, 0x14, 0x14, 0)?;
                self.hooks.push((guid, PopulationHook::QuestAttach(QUESTINT_SIEGE_ON_HAGGORATH)));
                self.hooks.push((guid, PopulationHook::UniqueSpawned));
                self.hooks.push((guid, PopulationHook::State(STATE_CORPSE_NOSELECT)));
            }
            0x2b..=0x2d => {
                self.hooks.push((guid, PopulationHook::QuestAttach(QUESTINT_RITE_OF_PASSAGE)));
                self.hooks.push((guid, PopulationHook::UniqueSpawned));
            }
            0x3c => {
                self.assign_minion_owner(unit, guid, true, false);
                let level = self.level_id(self.units[unit].room);
                let class = self.tables.level_monster(level, 0x1c5);
                self.spawn_minions_by_slot(unit, class, 10, 0x14, 0x40)?;
                self.hooks.push((guid, PopulationHook::QuestAttach(QUESTINT_BETRAYAL_OF_HAGGORATH)));
            }
            0x3e => self.spawn_minions_by_slot(unit, 0x17d, 0x14, 10, 0x40)?,
            _ => {}
        }
        Ok(())
    }

    /// Spawn in neutral mode at the unit's position without a region restriction.
    fn spawn_at_unit(&mut self, unit: usize, class: i32, radius: i32, flags: u32) -> io::Result<Option<usize>> {
        let (room, at) = (self.units[unit].room, self.units[unit].position);
        Ok(self.create_monster(room, None, at, class, 1, radius, flags, None)?.filter(|&m| m != usize::MAX))
    }

    /// Attach each successfully placed minion to its leader's list.
    fn spawn_minions_by_slot(&mut self, unit: usize, class: i32, radius: i32, count: i32, flags: u32) -> io::Result<()> {
        let guid = self.units[unit].guid as u32;
        for _ in 0..count {
            if let Some(minion) = self.spawn_at_unit(unit, class, radius, flags)? {
                self.assign_minion_owner(minion, guid, false, false);
                self.spawn_data(minion).listed_by = Some(guid);
            }
        }
        Ok(())
    }

    fn spawn_data(&mut self, unit: usize) -> &mut MonsterSpawn {
        self.units[unit].monster.as_mut().expect("a populated monster")
    }

    /// Replace the owner GUID and preserve previously set AI flags for ownership and boss transfer.
    fn assign_minion_owner(&mut self, unit: usize, guid: u32, param: bool, transfer: bool) {
        let data = self.spawn_data(unit);
        let (_, p, t) = data.owner.unwrap_or_default();
        data.owner = Some((guid, p || param, t || transfer));
    }

    /// Increment the level's unique count only on the first transition to unique.
    fn set_unique_monster_type(&mut self, unit: usize) {
        if self.spawn_data(unit).monster_type & MONTYPE_UNIQUE == 0 {
            let room = self.units[unit].room;
            self.region_mut(room).uniques += 1;
        }
        self.spawn_data(unit).monster_type |= MONTYPE_UNIQUE;
    }

    /// Place a pack leader away from warps. Only unrestricted placement retries at radius five.
    /// Mark the leader unique, roll modifiers and apply enchantments with a group range of three to
    /// six.
    pub(super) fn spawn_unique_pack(&mut self, room: usize, coord: Option<Coord>, class: i32, champion: bool) -> io::Result<Option<usize>> {
        let Some(position) = self.random_position(room, coord, class, true)? else {
            return Ok(None);
        };
        let mut unit = self.create_monster(room, coord, position, class, 1, -1, 0x40, None)?;
        if unit.is_none() && coord.is_none() {
            unit = self.create_monster(room, None, position, class, 1, 5, 0x40, None)?;
        }
        let Some(unit) = unit else {
            return Ok(None);
        };
        self.set_unique_monster_type(unit);
        self.spawn_data(unit).monster_type |= MONTYPE_BIT0;
        // The leader starts as its own owner.
        self.assign_minion_owner(unit, self.units[unit].guid as u32, true, false);
        self.roll_umods(unit, champion);
        self.apply_enchantments(coord, unit, true, 3, 6)?;
        Ok(Some(unit))
    }

    /// Roll modifiers on the unit seed and mark a champion when
    /// [`PopulationTables::roll_and_assign_umods`] selects one.
    fn roll_umods(&mut self, unit: usize, champion: bool) {
        let tables = self.tables.clone();
        let class = self.units[unit].class;
        let (difficulty, expansion) = (self.difficulty, self.expansion);
        let mut umods = self.spawn_data(unit).umods;
        let became_champion = tables.roll_and_assign_umods(&mut self.units[unit].seed, class, difficulty, expansion, &mut umods, champion);
        if became_champion {
            self.spawn_data(unit).monster_type |= MONTYPE_CHAMPION;
        }
        self.spawn_data(unit).umods = umods;
    }

    /// Spawn minions when requested. Initialize modifiers 1 through 4 and then the leader's list.
    /// Apply each to the leader and pass it to the owner's minions with application disabled.
    fn apply_enchantments(&mut self, coord: Option<Coord>, unit: usize, spawn_minions: bool, min: i32, max: i32) -> io::Result<()> {
        if spawn_minions {
            self.spawn_minions_for_boss(coord, min, max, unit)?;
        }
        for id in [1, 2, 3, 4] {
            self.dispatch_umod_init(unit, id, true);
            self.call_for_each_minion(unit, id);
        }
        // The list is read slot by slot: an init does not change it.
        let list = self.spawn_data(unit).umods;
        for id in list.into_iter().take_while(|&u| u != 0) {
            self.dispatch_umod_init(unit, id, true);
            self.call_for_each_minion(unit, id);
        }
        Ok(())
    }

    /// Queue modifier initialization for live replay. When applying the modifier, draw the name
    /// seed or set the Ghostly or Possessed type bits as appropriate.
    fn dispatch_umod_init(&mut self, unit: usize, id: u8, apply: bool) {
        if !umod::has_init(id) {
            return;
        }
        if id == 1 && apply {
            let draw = self.units[unit].seed.draw();
            self.spawn_data(unit).name_seed = draw as u16;
        }
        // The boss's minions may already exist, but later packs in this batch do not.
        let aura_last_monster = if id == AURA_ENCHANTED && apply {
            self.units.iter().rev().find(|u| u.kind == MONSTER).map(|u| u.guid as u32)
        } else {
            None
        };
        let data = self.spawn_data(unit);
        match (id, apply) {
            (36, true) => data.monster_type |= umod::MONTYPE_GHOSTLY,
            (38, true) => data.monster_type |= umod::MONTYPE_POSSESSED,
            _ => {}
        }
        let boss_no = data.super_unique as i16;
        let name_seed = data.name_seed;
        data.inits.push(UmodInit { umod: id, apply, name_seed, boss_no, aura_last_monster });
    }

    /// Only a monster AI owner supplies a minion list. Initialize each listed monster with
    /// application disabled.
    fn call_for_each_minion(&mut self, unit: usize, id: u8) {
        if !umod::has_init(id) {
            return;
        }
        let Some((owner, _, _)) = self.spawn_data(unit).owner else { return };
        if !self.units.iter().any(|u| u.kind == MONSTER && u.guid as u32 == owner) {
            return;
        }
        let minions: Vec<usize> = (0..self.units.len())
            .filter(|&i| self.units[i].kind == MONSTER && self.units[i].monster.as_ref().is_some_and(|m| m.listed_by == Some(owner)))
            .collect();
        for minion in minions {
            self.dispatch_umod_init(minion, id, false);
        }
    }

    /// Champions skip this group. Otherwise draw an inclusive group size and spawn the first minion
    /// class or the leader's class at radius three. Transfer enchantments and mark each minion.
    fn spawn_minions_for_boss(&mut self, coord: Option<Coord>, min: i32, max: i32, unit: usize) -> io::Result<()> {
        if self.spawn_data(unit).monster_type & MONTYPE_CHAMPION != 0 {
            return Ok(());
        }
        let class = self.units[unit].class;
        let minion1 = self.tables.monster(class)?.minions[0];
        let minion = if minion1 >= 0 && self.tables.monster(minion1).is_ok() { minion1 } else { class };
        let count = self.units[unit].seed.draw_below(max - min + 1) as i32 + min;
        for _ in 0..count {
            let (room, at) = (self.units[unit].room, self.units[unit].position);
            let Some(spawned) = self.create_monster(room, coord, at, minion, 1, 3, 0x40, Some(unit))? else {
                continue;
            };
            self.transfer_enchantments(unit, spawned);
            // Record ownership in the minion, the leader's list and the minion AI.
            let guid = self.units[unit].guid as u32;
            self.assign_minion_owner(spawned, guid, false, false);
            let data = self.spawn_data(spawned);
            data.listed_by = Some(guid);
            data.ai_owner = Some(guid);
            data.monster_type |= MONTYPE_MINION;
        }
        Ok(())
    }

    /// Copy transferable modifiers in order starting at the first free destination slot.
    fn transfer_enchantments(&mut self, from: usize, to: usize) {
        let source = self.spawn_data(from).umods;
        let mut list = self.spawn_data(to).umods;
        // The loop counts slots from the first free one but advances the destination only on
        // a copied UMod.
        let start = list.iter().position(|&u| u == 0).unwrap_or(9);
        let mut write = start;
        for &id in &source[..9 - start] {
            let Some(row) = self.tables.umods.get(usize::from(id)).filter(|_| id != 0) else {
                break;
            };
            if row.xfer {
                list[write] = id;
                write += 1;
            }
        }
        self.spawn_data(to).umods = list;
    }

    /// Champions add one to three more of their class at radius four. Each can spawn its own group
    /// and receives modifier 0x10.
    fn set_minions_for_boss(&mut self, coord: Option<Coord>, class: i32, unit: usize) -> io::Result<()> {
        if self.spawn_data(unit).monster_type & MONTYPE_CHAMPION == 0 {
            return Ok(());
        }
        let count = self.units[unit].seed.draw() % 3 + 1;
        for _ in 0..count {
            let (room, at) = (self.units[unit].room, self.units[unit].position);
            if let Some(member) = self.create_monster(room, coord, at, class, 1, 4, 0, Some(unit))?.filter(|&m| m != usize::MAX) {
                self.add_unique_modifier(member, 0x10)?;
            }
        }
        Ok(())
    }

    /// Skip champions. Mark the monster unique, set type bits 5, append the modifier and apply
    /// enchantments without spawning a group.
    fn add_unique_modifier(&mut self, unit: usize, umod: u8) -> io::Result<()> {
        if self.spawn_data(unit).monster_type & MONTYPE_CHAMPION != 0 {
            return Ok(());
        }
        self.set_unique_monster_type(unit);
        self.spawn_data(unit).monster_type |= MONTYPE_CHAMPION | MONTYPE_BIT0;
        let data = self.spawn_data(unit);
        let Some(slot) = data.umods.iter().position(|&u| u == 0) else {
            return Ok(());
        };
        data.umods[slot] = umod;
        self.apply_enchantments(None, unit, true, 0, 0)
    }

    /// Check room eligibility before rolling monster density and groups.
    fn spawn_room_monsters(&mut self, room: usize) -> io::Result<()> {
        if self.is_town(room) {
            self.town_region.rooms_count += 1;
            if self.town[room].flags & 0x800000 == 0 && self.town_region.density != 0 {
                return Err(unsupported("Rogue Encampment room monsters (MonDen)"));
            }
            return Ok(());
        }
        let w = self.wild_of(room)?;
        self.wild[w].region.rooms_count += 1;
        if self.unpopulated(room - self.town.len()) {
            return Ok(());
        }
        if self.wild[w].region.level_rooms < 0 {
            self.wild[w].region.level_rooms = self.level_room_count(w);
        }
        if self.wild[w].region.density == 0 || self.wild[w].region.level_rooms == 0 {
            return Ok(());
        }
        self.wild[w].region.density = self.wild[w].region.density.min(10000);
        // Each indexed non-node rectangle gets its own density slots.
        let entries: Vec<Coord> = self
            .coord_entries(room)?
            .into_iter()
            .enumerate()
            .filter(|(_, entry)| entry.index != 0 && !entry.node && (entry.rect[0] != 0 || entry.rect[2] != 0))
            .map(|(slot, entry)| Coord::new(room, slot, entry))
            .collect();
        let mut spawned = false;
        for coord in entries {
            let slots = (coord.rect[3] - coord.rect[1]) / 3 * ((coord.rect[2] - coord.rect[0]) / 3);
            for _ in 0..slots {
                if (self.game_seed.draw() % 100000) as i32 > self.wild[w].region.density {
                    continue;
                }
                // Choose by rarity, then allow a spawn replacement above 20 on the percentage roll.
                if self.wild[w].region.counter == 0 {
                    return Ok(());
                }
                let total_rarity = self.wild[w].region.total_rarity;
                let mut bucket = self.room_seed(room).draw_below(total_rarity) as i32 + 1;
                let mut k = 0;
                while k < self.wild[w].region.counter {
                    bucket -= self.wild[w].region.fields[k].rarity;
                    if bucket <= 0 {
                        break;
                    }
                    k += 1;
                }
                let mut class = self
                    .wild[w]
                    .region
                    .fields
                    .get(k)
                    .ok_or_else(|| unsupported("Blood Moor rarity roll past the fields"))?
                    .class;
                let tables = self.tables.clone();
                let mut row = tables.monster(class)?;
                if row.spawn >= 0 && row.flags[2] & 0x80 != 0 && self.room_seed(room).draw() % 100 > 0x14 {
                    class = row.spawn;
                    row = tables.monster(class)?;
                }
                // Only zero selects a unique pack. Results 1 and 2 both use ordinary groups, so
                // formations never spawn here.
                if self.check_spawn_density(w, room) == 0 {
                    // Draw the unique pack's class for this level and difficulty.
                    let class = self.roll_umon(room)?.unwrap_or(0);
                    if let Some(unit) = self.spawn_unique_pack(room, Some(coord), class, true)? {
                        self.set_minions_for_boss(Some(coord), class, unit)?;
                        spawned = true;
                    }
                    continue;
                }
                // Fallen and Scarab base classes always use a group size of one.
                let [min, max] = if row.base == 19 || row.base == 91 {
                    [1, 1]
                } else {
                    row.group
                };
                if row.sparse != 0 && (self.game_seed.draw() % 100) as i32 > row.sparse {
                    continue;
                }
                if self.spawn_with_minions(room, coord, min, max, class)?.is_some() {
                    spawned = true;
                }
            }
        }
        if spawned {
            self.wild[w].region.rooms_with_monsters += 1;
        }
        Ok(())
    }

    /// Normal draws once from valid `umon` entries. Nightmare and Hell use the weighted `nmon`
    /// region table and allow spawn replacement on a nonzero percentage roll.
    fn roll_umon(&mut self, room: usize) -> io::Result<Option<i32>> {
        if self.difficulty != 0 {
            let (counter, total_rarity, fields) = match self.wild_index(room) {
                Some(w) => {
                    let r = &self.wild[w].region;
                    (r.counter, r.total_rarity, r.fields.as_slice())
                }
                None => (self.town_region.counter, self.town_region.total_rarity, self.town_region.fields.as_slice()),
            };
            if counter == 0 {
                return Ok(None);
            }
            let classes: Vec<(i32, i32)> = fields[..counter].iter().map(|f| (f.class, f.rarity)).collect();
            let mut bucket = self.room_seed(room).draw_below(total_rarity) as i32 + 1;
            let mut class = classes[0].0;
            for &(c, rarity) in &classes {
                class = c;
                bucket -= rarity;
                if bucket <= 0 {
                    break;
                }
            }
            let tables = self.tables.clone();
            if let Ok(row) = tables.monster(class)
                && row.spawn >= 0
                && row.flags[2] & 0x80 != 0
                && self.room_seed(room).draw() % 100 > 0
            {
                class = row.spawn;
            }
            return Ok(tables.monster(class).is_ok().then_some(class));
        }
        let level = self.level_row(room);
        let (count, umon) = (level.umon_count, level.umon);
        if count == 0 {
            return Ok(None);
        }
        let pick = self.room_seed(room).draw_below(i32::from(count as u8)) as usize;
        let class = *umon.get(pick).ok_or_else(|| unsupported("umon pick past the 25 columns"))?;
        Ok(self.tables.monster(class).is_ok().then_some(class))
    }

    /// A density result of zero selects a unique pack.
    fn check_spawn_density(&mut self, w: usize, room: usize) -> i32 {
        let region = &self.wild[w].region;
        let uniques = i32::from(region.uniques as u8);
        let (boss_min, boss_max, rooms, level_rooms) = (region.boss_min, region.boss_max, region.rooms_count, region.level_rooms);
        if uniques < boss_min && level_rooms != 0 && ((self.room_seed(room).draw() % 100) as i32) < rooms * 100 / level_rooms {
            return 0;
        }
        if uniques < boss_max && self.room_seed(room).draw() % 100 <= 5 {
            return 0;
        }
        if self.room_seed(room).draw() % 100 > 0x23 { 2 } else { 1 }
    }

    // ------------------------------------------------------------------ objects

    fn create_object(&mut self, class: i32, position: [i32; 2], room: usize, mode: i32) -> io::Result<usize> {
        let row = self.tables.object(class)?.clone();
        let unit = self.new_unit(OBJECT, class, position, room, mode);
        self.init_object(unit, &row)?;
        self.place_object(unit);
        let mode = self.units[unit].mode as usize;
        let remove_collision = self.units[unit].object.as_ref().is_some_and(|o| o.remove_collision);
        if !remove_collision && row.has_collision.get(mode).is_some_and(|&c| c != 0) {
            self.add_vector(room, position, row.size, row.collision_type());
        }
        Ok(unit)
    }

    /// Initialize one preset without intervening room population draws before an interaction.
    #[cfg(feature = "test-support")]
    pub fn init_unit_object_for_test(&mut self, class: i32, at: [i32; 2], room: usize, mode: i32) -> io::Result<Option<usize>> {
        self.init_unit_object(class, at, room, mode)
    }

    /// Resolve nine random object classes starting at 0x23e. Shrine bands create class 0x88 in the
    /// preset mode and map rolls 4 and 5 to shrine ID 2. Class 0x244 rolls a sparkly chest, 0x245 a
    /// regular chest and 0x246 the next false tomb symbol.
    fn init_unit_object(&mut self, class: i32, at: [i32; 2], room: usize, mode: i32) -> io::Result<Option<usize>> {
        const BANDS: [[u32; 3]; 6] = [[0x88, 2, 6], [0x88, 7, 7], [0x88, 8, 0xb], [0x88, 0xc, 0xc], [0x88, 1, 5], [0x88, 0xe, 0xe]];
        const TOWER_CELLAR_5: i32 = 0x19;
        match class {
            0x23e..=0x243 => {
                let [object, low, high] = BANDS[(class - 0x23e) as usize];
                let unit = self.create_object(object as i32, at, room, mode)?;
                let mut line = self.units[unit].seed.draw_below((high - low) as i32) + low;
                if line == 5 || line == 4 {
                    line = 2;
                }
                if let Some(state) = self.units[unit].object.as_mut() {
                    state.shrine = i32::from(line as u8);
                }
                Ok(Some(unit))
            }
            0x244 => {
                let level = self.level_id(room);
                let chest = if level == TOWER_CELLAR_5 { 0x173 } else { class };
                let unit = self.make_random_chest(chest, at, room)?;
                let state = self.units[unit].object.get_or_insert_with(Default::default);
                state.finish_sparkly_chest_preset(level, &mut self.control);
                if level == TOWER_CELLAR_5 {
                    state.shrine = 3;
                }
                self.units[unit].mode = 0;
                Ok(Some(unit))
            }
            0x245 => self.make_random_chest(class, at, room).map(Some),
            0x246 => {
                let tomb_class = self.next_false_tomb_portal_class();
                self.create_object(tomb_class, at, room, 0).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Cycle the six decoy tomb symbols around the Summoner, skipping `staff_tomb_level - 0x42`.
    /// Use 0x133 when the staff tomb is unset.
    fn next_false_tomb_portal_class(&mut self) -> i32 {
        const TABLE: [i32; 7] = [0x139, 0x138, 0x134, 0x136, 0x137, 0x135, 0x133];
        if self.staff_tomb_level == 0 {
            return 0x133;
        }
        let real = self.staff_tomb_level - 0x42;
        let mut ring = [0x133; 6];
        let mut placed = 0usize;
        let mut idx = 0i32;
        for _ in 0..7 {
            if idx == real {
                idx += 1;
            } else if idx < 7 && placed < 6 {
                ring[placed] = TABLE[idx as usize];
                placed += 1;
                idx += 1;
            }
        }
        if self.false_tomb_ring_index == 6 {
            self.false_tomb_ring_index = 0;
        }
        let class = ring[self.false_tomb_ring_index];
        self.false_tomb_ring_index += 1;
        class
    }

    /// Act I draws from 13 default chests. Act II uses two low bits in the Arcane Sanctuary and one
    /// for 0x57 or 0x58 elsewhere, with a possible override to 0x173. Chests start in mode 0.
    fn make_random_chest(&mut self, class: i32, at: [i32; 2], room: usize) -> io::Result<usize> {
        const DEFAULT_CHESTS: [i32; 13] = [5, 6, 0x8b, 0x8c, 0x8d, 0x90, 0xb0, 0xb1, 0xc6, 0xf0, 0xf1, 0xf2, 0xf3];
        const ARCANE_SANCTUARY: i32 = 74;
        const TRAVINCAL: i32 = 83;
        let level = self.level_id(room);
        let mut chest = match level {
            ..=39 | 103.. => DEFAULT_CHESTS[(self.control.draw() % 13) as usize],
            ARCANE_SANCTUARY => [0x183, 0x185, 0x186, 0x187][(self.control.draw() & 3) as usize],
            40..=73 => [0x57, 0x58][(self.control.draw() & 1) as usize],
            TRAVINCAL => [0x149, 0x14a, 0x14b, 0x14c][(self.control.draw() & 3) as usize],
            75..=102 => [0xb5, 0xb7][(self.control.draw() & 1) as usize],
        };
        if class == 0x173 {
            chest = 0x173;
        }
        self.create_object(chest, at, room, 0)
    }

    /// Create an object after population, drawing its seed and assigning a GUID before
    /// initialization. The caller applies [`ObjectShape`] collision on the live map.
    pub fn create_live_object(&mut self, class: i32, position: [i32; 2], room: usize, mode: i32) -> io::Result<usize> {
        let row = self.tables.object(class)?.clone();
        let unit = self.new_unit(OBJECT, class, position, room, mode);
        self.init_object(unit, &row)?;
        self.place_object(unit);
        Ok(unit)
    }

    /// Look up a shrine by ID, returning `None` outside the table.
    pub fn shrine_row(&self, id: u8) -> Option<ShrineRow> {
        self.tables.shrine_rows.get(usize::from(id)).copied()
    }

    /// Select `MonLvlEx` or `MonLvl` for the difficulty. Invalid levels and difficulties default to
    /// 1.
    pub fn monster_level_for_difficulty(&self, level: i32, difficulty: u8, expansion: bool) -> i32 {
        if difficulty >= 3 || level <= 0 {
            return 1;
        }
        self.tables.levels.get(level as usize).map_or(1, |row| row.monster_levels[usize::from(expansion)][usize::from(difficulty)])
    }

    /// Object interactions draw from the shared control stream.
    pub fn control_seed(&mut self) -> std::sync::MutexGuard<'_, Seed> {
        self.control.seed()
    }

    /// Create monsters for Act IV and V quest markers and live quest spawns.
    pub fn spawn_quest_monster_at_room_pos(
        &mut self,
        room: usize,
        at: [i32; 2],
        class: i32,
        mode: i32,
        radius: i32,
        flags: u32,
    ) -> io::Result<Option<usize>> {
        Ok(self.create_monster(room, None, at, class, mode, radius, flags, None)?.filter(|&u| u != usize::MAX))
    }

    /// Resolve the hardcoded SuperUnique index before spawning.
    pub fn spawn_super_unique_by_hc_idx(&mut self, room: usize, at: [i32; 2], hc_idx: i32) -> io::Result<Option<usize>> {
        let Some(row_id) = self.tables.super_uniques.iter().position(|r| r.hc_idx == hc_idx) else {
            return Ok(None);
        };
        self.spawn_super_unique(room, at, row_id as i32)
    }

    /// Room bounds in subtiles as `[x0, y0, x1, y1]`.
    pub(crate) fn room_subtile_rect(&self, room: usize) -> [i32; 4] {
        self.subtile_rect(room)
    }

    /// Find the nearby room containing a quest position.
    pub(crate) fn better_room_at(&mut self, room: usize, at: [i32; 2]) -> Option<usize> {
        self.better(room, at)
    }

    /// Number of MonStats records.
    pub fn monstats_len(&self) -> usize {
        self.tables.monsters.len()
    }

    /// The zoo flag is bit 6 of MonStats flag byte 2.
    pub fn monstats_is_zoo(&self, class: i32) -> bool {
        usize::try_from(class)
            .ok()
            .and_then(|idx| self.tables.monsters.get(idx))
            .is_some_and(|row| row.flags[2] & (1 << 6) != 0)
    }

    /// The objects.txt fields of `class` a live object needs.
    pub fn object_shape(&self, class: i32) -> io::Result<ObjectShape> {
        let row = self.tables.object(class)?;
        Ok(ObjectShape {
            size: row.size,
            has_collision: row.has_collision,
            collision_type: row.collision_type(),
            sub_class: row.sub_class,
            selectable: row.selectable,
            restore: row.restore,
            restore_virgins: row.restore_virgins,
            cycle_anim: row.cycle_anim,
            modes: row.modes,
            frame_cnt: row.frame_cnt,
            frame_delta: row.frame_delta,
            operate: row.operate,
            parm: row.parm,
            is_attackable: row.is_attackable,
            monster_ok: row.monster_ok,
            operate_range: row.operate_range,
            shrine_function: row.shrine_function,
            damage: row.damage,
            init: row.init,
            pre_operate: row.pre_operate,
            door: row.door,
        })
    }

    /// Initialize the object using the shared control stream.
    fn init_object(&mut self, unit: usize, row: &ObjectRow) -> io::Result<()> {
        let tables = self.tables.clone();
        let level_id = self.level_id(self.units[unit].room) as u32;
        let level = &tables.levels[level_id as usize];
        let mut state = ObjectSpawn::default();
        let mut mode = self.units[unit].mode;
        let class = self.units[unit].class;
        if tables.summit_object(class) && level_id == crate::preset_resources::act45::COLOSSAL_SUMMIT as u32 {
            let guid = self.units[unit].guid as u32;
            if class == 583 {
                self.colossal.altar = Some(guid);
                mode = if self.colossal.used { 2 } else { 0 };
            } else if row.init == 80 {
                let slot = (class - 584) as usize;
                self.colossal.statues[slot] = Some(guid);
                mode = i32::from(self.colossal.modes[slot]);
                // Room retirement discarded the old GUID's event.
                if let Some(at) = self.colossal.wake_at[slot] {
                    state.events.push((7, at.saturating_sub(self.game_frame)));
                }
            }
        }
        // Read Selectable with the original mode before initialization can change it.
        let created_mode = mode;
        // A mode update marks the object for a client update.
        let mut changed = false;
        let mode_end = |m: usize| (row.frame_cnt[m] >> 8) + 1;
        match row.init {
            0 => {}
            // Door markers require no initialization.
            5 => {}
            1 => {
                // Choose a shrine type from the eligible pool.
                let c = &mut self.control;
                let level_min = |id: usize| tables.shrine_levels.get(id).copied().unwrap_or(0);
                let p = row.parm0;
                let mut id;
                if p != 0 {
                    let mut category = match p {
                        1 => 2,
                        2 => 3,
                        _ => 4,
                    };
                    if p != 1 && p != 2 && c.draw() % 10 == 0 {
                        category = 1;
                    }
                    id = self.select_random_shrine_type(level_id, category)?;
                } else {
                    let mut tries = 8;
                    loop {
                        id = c.draw_below(tables.shrine_levels.len() as i32 - 1) as usize + 1;
                        if level_id >= level_min(id) {
                            break;
                        }
                        tries -= 1;
                        if tries <= 0 {
                            break;
                        }
                    }
                }
                state.shrine = match id {
                    5 => 3,
                    4 => 2,
                    0x10 => 0x12,
                    other => other as i32,
                };
            }
            // Urn and chest rolls always use Normal MonLvl[0], even on higher difficulties and in
            // expansion games. Sparkly chests set their flag after ordinary chest initialization.
            2 | 3 | 57 => {
                let c = &mut self.control;
                if ((c.draw() % 100) as i32) < level.monster_level / 8 + 5 {
                    state.trap = c.roll_range(1, 9);
                }
                if row.init != 2 {
                    if row.lockable {
                        state.locked = i32::from(((c.draw() % 100) as i32) < level.monster_level / 2 + 8);
                    }
                    let seed = Seed::from_initial(c.draw() % 0xfffe + 1);
                    self.units[unit].seed = seed.clone();
                    state.seed = Some(seed);
                }
                state.chest_byte = Some(state.trap as u8 | if state.locked != 0 { 0x80 } else { 0 });
                if row.init == 57 {
                    state.spark = 1;
                }
            }
            // Torches start in mode 2.
            8 => {
                mode = 2;
                changed = true;
            }
            // Both markers switch to mode 1.
            14 | 26 => {
                mode = 1;
                changed = true;
            }
            // A goo pile gets shrine ID 3 on 333 of 1000 control rolls.
            27 => {
                if ((self.control.draw() % 1000) as i32) < 0x14d {
                    state.shrine = 3;
                }
            }
            // An odd draw lights the Hell Brazier.
            34 => {
                if self.control.draw() & 1 != 0 {
                    mode = 1;
                    changed = true;
                }
            }
            // Store the act's town level as the destination. A field portal in mode 1 stamps
            // collision again (an idempotent OR) and schedules event 1 at animation end. A town
            // portal in mode 2 skips both steps.
            11 => {
                state.shrine = self.town_level;
                if mode == 1 {
                    state.events.push((1, mode_end(1)));
                }
            }
            // A neutral permanent portal starts operating, blocks collision and schedules event 1.
            12 => {
                if mode == 0 {
                    mode = 1;
                    changed = true;
                    state.events.push((1, mode_end(1)));
                }
                // The room's level determines the permanent portal destination.
                state.shrine = match level_id {
                    1 => 0x27,
                    39 => 1,
                    38 => 4,
                    4 => 0x26,
                    74 => 0x2e,
                    46 => 0x4a,
                    109 => 0x79,
                    121 => 0x6d,
                    125 => 0x6f,
                    126 => 0x70,
                    127 => 0x75,
                    111 => {
                        state.events.push((0xb, 1));
                        0x7d
                    }
                    112 => {
                        state.events.push((0xb, 1));
                        0x7e
                    }
                    117 => {
                        state.events.push((0xb, 1));
                        0x7f
                    }
                    // The linked end on the Colossal Summit receives its destination from the pair.
                    137 if mode == 2 && self.has_preset_spawn(137, 11) => 0,
                    2..=37 | 40..=73 | 75..=102 | 103..=110 | 120 | 133..=136 => 0,
                    other => return Err(unsupported(format!("permanent portal in level {other}"))),
                };
            }
            // The Rogue Encampment uses a separate event and delay.
            10 => {
                if level_id == 1 {
                    state.events.push((8, 0x3c));
                } else {
                    mode = 2;
                    changed = true;
                    state.events.push((0, 0x19));
                }
            }
            // Active trapped souls schedule event 9 after 35 frames.
            51 => {
                if mode == 1 || mode == 2 {
                    state.events.push((9, 0x23));
                }
            }
            // Stagger fissure updates with a control draw.
            58 => {
                let r = self.control.draw();
                state.events.push((8, (r % 0xfa) + 0x19));
            }
            // Start the afterglow and schedule both the delayed update and animation end.
            59 => {
                if mode == 0 {
                    mode = 1;
                    changed = true;
                    state.events.push((7, 0x1b));
                    state.events.push((1, mode_end(1)));
                }
            }
            // Fire with mode 2 but no mode 0 starts in mode 2 when created neutral. Schedule a trap
            // update after 25 frames.
            22 => {
                if row.modes[2] != 0 && mode == 0 && row.modes[0] == 0 {
                    mode = 2;
                    changed = true;
                    // Unsynchronized fire rolls its animation speed on the same stream as later hits.
                    self.units[unit].seed.draw_below(row.opened_speed_variance);
                }
                state.events.push((0, 0x19));
            }
            // Check floor trap proximity after 25 frames.
            24 => state.events.push((3, 0x19)),
            // Wells store twice the low byte of Parm2 as the shrine ID.
            16 => state.shrine = i32::from((row.parm2 as u8).wrapping_mul(2)),
            // A pending activation in this room opens a neutral waypoint and consumes the pending
            // list. Schedule event 1 after the opening animation. Otherwise town waypoints start in
            // mode 2.
            17 => {
                let room = self.units[unit].room;
                let pending = self.waypoint_activations.iter().any(|&(at, owner)| owner == room || self.contains(room, at));
                if pending {
                    if mode == 0 {
                        mode = 1;
                        changed = true;
                        state.events.push((1, row.frame_cnt[1] >> 8));
                    }
                    self.waypoint_activations.clear();
                } else if self.is_town(room) {
                    // Town waypoints start open.
                    mode = 2;
                    changed = true;
                }
            }
            // The Tower Tome uses mode 3 during the quest introduction.
            4 => {
                if !self.quest_view.tower_not_intro {
                    mode = 3;
                }
            }
            // Restore the Cairn Stone and check for a pending portal.
            6 => {
                let class = self.units[unit].class;
                let guid = self.units[unit].guid;
                let q = &mut self.quest_view;
                if !q.cain_not_intro || q.stones_restore_pending {
                    q.stones_restore_pending = false;
                    if !q.portal_made && class == 0x11 {
                        q.portal_guid = guid;
                        if !q.portal_timer_armed {
                            q.portal_timer_armed = true;
                            q.portal_timer = true;
                        }
                    }
                    mode = 2;
                } else if !q.stones_solved && !q.objects_activated {
                    let slot = (class - 0x11) as usize;
                    if q.portal_spawn_pending.get(slot) == Some(&true) {
                        q.portal_spawn_pending[slot] = false;
                        mode = 0;
                    }
                } else {
                    mode = 2;
                }
            }
            // Remember the Inifuss tree and restore its quest mode. An introduction or prior
            // activation sets mode 1.
            9 => {
                let q = &mut self.quest_view;
                q.tree_saved = true;
                if !q.cain_not_intro || q.objects_activated {
                    q.tree_mode = 1;
                }
                mode = q.tree_mode;
            }
            // Attach the invisible marker to the Search for Cain without changing its mode. Class
            // 0x3d also arms the rescue with its GUID.
            13 => {
                if self.units[unit].class == 0x3d {
                    self.quest_view.rescue_trigger = Some(self.units[unit].guid);
                }
            }
            // A neutral placeholder switches to mode 2 and drops one to nine nearby gold piles.
            28 => {
                if mode == 0 {
                    mode = 2;
                    changed = true;
                    // Use the monster level for this difficulty and expansion setting.
                    let monster_level = self.monster_level_for_difficulty(level_id as i32, self.difficulty, self.expansion);
                    self.gold_placeholder(unit, monster_level)?;
                }
            }
            // The marker takes its seed first, but Cain enters the room before the marker
            // and takes his monster ID before any later presets.
            54 => {
                let u = &self.units[unit];
                self.cain_start = Some((u.guid, u.position));
                if matches!(self.quest_view.town_cain, TownCain::Pending | TownCain::Blocked) {
                    self.quest_view.town_cain = TownCain::Blocked;
                    let mut search = TownCainSearch::new(u.room, u.position, |x, y| self.contains(u.room, [x, y]));
                    while let Some((room, at, radius)) = search.next_attempt(
                        self,
                        Self::better,
                        |pop, room, at| super::quest_obj_init::find_spawnable_location(pop, room, at, 2, COLLIDE_MONSTER, 100),
                    ) {
                        if let Some(id) = self.spawn_quest_monster_at_room_pos(room, at, TownCain::CLASS, MODE_NEUTRAL, radius, 0)? {
                            self.units[id].resurrect = true;
                            self.quest_view.town_cain = TownCain::Placed(self.units[id].guid as u32);
                            break;
                        }
                    }
                }
            }
            // Restore the gibbet's animation from the cairn state and save its GUID.
            7 => {
                let guid = self.units[unit].guid;
                let q = &mut self.quest_view;
                mode = i32::from(q.gibbet_mode);
                // Reapplying even the initial mode sends the cage's targetability.
                state.do_update = true;
                q.gibbet_saved = true;
                q.gibbet_guid = guid;
            }
            // Record the Malus and its GUID. The quest introduction forces mode 2 before applying
            // the saved mode.
            15 => {
                let guid = self.units[unit].guid;
                let q = &mut self.quest_view;
                q.malus_taken = 1;
                q.malus_guid = guid;
                if !q.tools_not_intro {
                    q.malus_mode = 2;
                }
                mode = i32::from(q.malus_mode);
            }
            // The quest needs live actor placement to decide whether this chest needs a retry.
            47 => self.quest_view.countess_new_chests.push(self.units[unit].guid as u32),
            // Cain's freed cage opens and schedules event 7 after 25 frames.
            61 => {
                if mode != 1 {
                    mode = 1;
                    changed = true;
                }
                state.events.push((7, 0x19));
            }
            // IDs 35, 36 and 40 have no initializer.
            35 | 36 | 40 => {}
            // Dispatch Act IV and V quest markers to their shared initializer.
            init @ (48 | 55 | 56 | 62..=79) => {
                self.init_act45_quest_object(unit, init, row, &mut mode, &mut state)?;
            }
            // Summit statue modes were restored before reading selectability.
            80 if tables.summit_object(self.units[unit].class) => {}
            // Handle Act II and III quest markers and ambient objects.
            init => {
                if !super::quest_obj_init::init_act2_act3_object(self, unit, row, created_mode, level_id, &mut mode, &mut state)? {
                    return Err(unsupported(format!("object init function {init} (class {})", self.units[unit].class)));
                }
            }
        }
        // Infer updates for handlers that return only a mode. Handlers that reapply the same
        // mode must set do_update themselves.
        if matches!(row.init, 4 | 6 | 9 | 15 | 18..=21 | 23 | 25 | 29..=33 | 37..=39 | 41..=46 | 49 | 50 | 52 | 53 | 55 | 56 | 60 | 62..=79)
            && mode != created_mode
        {
            changed = true;
        }
        state.selectable = i32::from(row.selectable.get(created_mode as usize).copied().unwrap_or(0));
        if row.pre_operate && self.control.draw_below(0xe) == 0 {
            mode = 2;
            changed = true;
        }
        state.do_update |= changed;
        self.units[unit].mode = mode;
        self.units[unit].object = Some(state);
        Ok(())
    }

    /// Map invalid categories to 2. Try up to eight control draws from the pool, treating ID 0 as
    /// 1, until the level meets the shrine minimum. An empty pool is an error.
    fn select_random_shrine_type(&mut self, level_id: u32, category: u8) -> io::Result<usize> {
        let category = if category == 0 || category > 4 { 2 } else { usize::from(category) };
        let tables = self.tables.clone();
        let pool = &tables.shrine_pools[category];
        if pool.is_empty() {
            return Err(unsupported("empty shrine pool"));
        }
        let level_min = |id: usize| tables.shrine_levels.get(id).copied().unwrap_or(0);
        let mut tries = 8;
        loop {
            let mut id = pool[self.control.draw_below(pool.len() as i32) as usize];
            if id == 0 {
                id = 1;
            }
            tries -= 1;
            if level_id >= level_min(id) || tries <= 0 {
                return Ok(id);
            }
        }
    }

    /// Try five control-stream positions inside the room, checking the footprint enlarged by six.
    fn place_random(&mut self, room: usize, class: i32, [mx, my]: [i32; 2]) -> io::Result<Option<usize>> {
        let (origin, size, _) = self.geometry(room);
        let (xs, ys, xz, yz) = (origin[0] * 5, origin[1] * 5, size[0] * 5, size[1] * 5);
        if xz < 2 || yz < 2 {
            return Ok(None);
        }
        for _ in 0..5 {
            let x = self.control.draw_below(xz - mx - 1) as i32 + xs;
            let y = self.control.draw_below(yz - my - 1) as i32 + ys;
            if x == 0 || y == 0 {
                continue;
            }
            if (x & 0xffff) < xs + 1 || (y & 0xffff) < ys + 1 {
                continue;
            }
            if (x & 0xffff) >= xs - 1 + xz || (y & 0xffff) >= ys - 1 + yz {
                continue;
            }
            if self.check_vector(room, [x, y], [mx + 6, my + 6], 0x3f11) == 0 {
                return self.create_object(class, [x, y], room, 0).map(Some);
            }
        }
        Ok(None)
    }

    /// A control roll above 70 places flies (0x67) on the corpse.
    fn spawn_flies_on_corpse(&mut self, unit: usize) -> io::Result<()> {
        if self.control.draw() % 100 > 70 {
            let (at, room) = (self.units[unit].position, self.units[unit].room);
            self.create_object(FLIES, at, room, 0)?;
        }
        Ok(())
    }

    /// Check the 16-bit position against the room border and size margin. Require mask 0xc01 clear
    /// over the size plus seven and 0x3f11 clear over the footprint.
    fn spawn_collision(&mut self, room: usize, at: [i32; 2], size: [i32; 2]) -> bool {
        let (origin, extent, _) = self.geometry(room);
        let (xs, ys, xz, yz) = (origin[0] * 5, origin[1] * 5, extent[0] * 5, extent[1] * 5);
        if xz < size[0] + 2 || yz < size[1] + 2 {
            return false;
        }
        let (x, y) = (at[0] & 0xffff, at[1] & 0xffff);
        if x <= xs + 1 || y <= ys + 1 || x >= xs - size[0] - 2 + xz || y >= ys - size[1] - 2 + yz {
            return false;
        }
        self.check_vector(room, at, [size[0] + 7, size[1] + 7], 0xc01) == 0 && self.check_vector(room, at, size, 0x3f11) == 0
    }

    /// Roll the chance and one of four corpse layouts. Try eight cells for a clear 5x5 area. At
    /// each usable offset of the first fit, choose class 0x39 or 0x3a and roll for flies. Return
    /// the last object created.
    fn populate_fn7(&mut self, room: usize, class: i32, chance: u32) -> io::Result<Option<usize>> {
        /// Offsets grouped by corpse layout.
        const GROUPS: [&[[i32; 2]]; 4] = [
            &[[-4, 0], [0, 0], [4, 0], [8, 0], [0, 4], [0, -4]],
            &[[-8, 0], [-4, 0], [0, 0], [4, 0], [8, 0]],
            &[[0, -8], [0, -4], [0, 0], [0, 4], [0, 8]],
            &[[-7, -5], [-5, -3], [-3, -1], [0, 0], [3, -1], [5, -3], [7, -5]],
        ];
        if self.control.draw() % 100 > chance {
            return Ok(None);
        }
        let group = GROUPS[self.control.draw_below(4) as usize];
        let size = self.tables.object(class)?.size;
        let (origin, extent, _) = self.geometry(room);
        let (xs, ys, xz, yz) = (origin[0] * 5, origin[1] * 5, extent[0] * 5, extent[1] * 5);
        for _ in 0..8 {
            let x = self.control.draw_below(xz - size[0] - 1) as i32 + xs;
            let y = self.control.draw_below(yz - size[1] - 1) as i32 + ys;
            if !self.spawn_collision(room, [x, y], [5, 5]) {
                continue;
            }
            let mut last = None;
            for &[dx, dy] in group {
                let at = [x + dx, y + dy];
                if self.spawn_collision(room, at, size) {
                    let corpse = (self.control.draw() & 1) as i32 + 0x39;
                    let unit = self.create_object(corpse, at, room, 0)?;
                    self.spawn_flies_on_corpse(unit)?;
                    last = Some(unit);
                }
            }
            return Ok(last);
        }
        Ok(None)
    }

    /// Attempt random placements up to the area-density target and return the last success.
    pub(super) fn populate_fn3(&mut self, room: usize, density: i32, class: i32, chance: u32) -> io::Result<Option<usize>> {
        if self.control.draw() % 100 > chance {
            return Ok(None);
        }
        let (_, size, _) = self.geometry(room);
        let (xz, yz) = (size[0] * 5, size[1] * 5);
        let row = self.tables.object(class)?;
        let (margin, selectable) = (row.size, row.selectable);
        let mut last = None;
        for _ in 0..((xz * yz >> 7) * density) >> 8 {
            if let Some(unit) = self.place_random(room, class, margin)? {
                // Pre-operation can change the mode after the initial targetability check.
                let spawned = &mut self.units[unit];
                let targetable = selectable.get(spawned.mode as usize).is_some_and(|&s| s != 0);
                spawned.object.as_mut().expect("placed object").selectable = i32::from(targetable);
                last = Some(unit);
            }
        }
        Ok(last)
    }

    /// Try special themes before placing ordinary object groups.
    fn populate_objects(&mut self, room: usize) -> io::Result<()> {
        // Skip waypoint rooms, border rooms and town rooms.
        let Some(moor) = self.moor_index(room) else {
            return Ok(());
        };
        let r = &self.stage.rooms[moor];
        if r.flags & 0x30000 != 0 || self.unpopulated(moor) || r.border {
            return Ok(());
        }
        let w = self.wild_of(room)?;
        let count = self.level_room_count(w);
        let wild = &mut self.wild[w];
        if wild.objects.level_rooms == i32::MAX {
            wild.objects.level_rooms = count;
        }
        wild.objects.rooms += 1;
        let tables = self.tables.clone();
        let level = &tables.levels[wild.id as usize];
        // A successful theme suppresses ordinary groups.
        if level.themes != 0 {
            let mut host = RoomHost { population: self, room, wild: w };
            if super::themes::roll_and_dispatch_populate_fn(&mut host, level.themes as u32)? == 1 {
                return Ok(());
            }
        }
        for slot in 0..8 {
            let group = level.object_groups[slot];
            let mut roll = self.room_seed(room).draw() % 100;
            // Earlier slots can already have closed the density gate.
            if self.wild[w].objects.density_threshold() && tables.object(i32::from(group))?.sub_class != 0 {
                roll = 100;
            }
            if group == 0 || roll > u32::from(level.object_chances[slot]) {
                continue;
            }
            let entries = tables
                .groups
                .get(usize::from(group))
                .ok_or_else(|| unsupported("object group outside objgroup.bin"))?;
            let draw = self.room_seed(room).draw();
            let mut cumulative = 0;
            for k in 0..8 {
                let class = entries.ids[k] as i32;
                if class == 0 {
                    break;
                }
                cumulative += u32::from(entries.chance[k]);
                let row = tables.object(class)?;
                if draw % 100 < cumulative && row.gore <= 2 {
                    let density = i32::from(entries.density[k]);
                    // All placement functions reject a group density of 0x80 or more.
                    if row.populate != 0 && density >= 0x80 {
                        return Err(unsupported(format!("object group density {density} (class {class})")));
                    }
                    match row.populate {
                        0 => {}
                        3 => {
                            self.populate_fn3(room, density, class, 100)?;
                        }
                        6 => {
                            if let Some(last) = self.populate_fn3(room, density, class, 100)? {
                                self.spawn_flies_on_corpse(last)?;
                            }
                        }
                        7 => {
                            self.populate_fn7(room, class, 100)?;
                        }
                        1 | 2 | 4 | 5 | 8 | 9 => {
                            let mut host = RoomHost { population: self, room, wild: w };
                            let populate = match row.populate {
                                1 => populate_fns::populate_fn1::<RoomHost<'_, 't>>,
                                2 => populate_fns::populate_fn2,
                                4 => populate_fns::populate_fn4,
                                5 => populate_fns::populate_fn5,
                                8 => populate_fns::populate_fn8,
                                _ => populate_fns::populate_fn9,
                            };
                            populate(&mut host, entries.density[k], class, 100)?;
                        }
                        other => return Err(unsupported(format!("object populate function {other} (class {class})"))),
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ presets

    /// Place non-monster presets before monsters. In event levels 0x85 through 0x88, reserve object
    /// slots for Uber bosses and spawn them after the monsters. Uber Tristram skips preset monsters
    /// and places all three bosses at the gibbet after the objects.
    fn spawn_presets(&mut self, room: usize) -> io::Result<()> {
        const MATRONS_DEN: i32 = 0x85;
        const FORGOTTEN_SANDS: i32 = 0x86;
        const FURNACE_OF_PAIN: i32 = 0x87;
        const UBER_TRISTRAM: i32 = 0x88;
        const UBER_MEPHISTO: i32 = 0x2c0;
        const UBER_DIABLO: i32 = 0x2c1;
        const UBER_IZUAL: i32 = 0x2c2;
        const LILITH: i32 = 0x2c3;
        const UBER_DURIEL: i32 = 0x2c4;
        const UBER_BAAL: i32 = 0x2c5;

        let level = self.level_id(room);
        let origin = self.geometry(room).0.map(|axis| axis * 5);
        let mut gibbet = None;
        let mut bosses = Vec::new();
        let (units, mut map_ai): (Vec<[i32; 5]>, Vec<Option<Vec<(i32, i32, i32)>>>) = match self.moor_index(room) {
            None => {
                let r = &self.town[room];
                let units: Vec<[i32; 5]> = r.tile_units.iter().chain(&r.presets).copied().collect();
                let mut paths = vec![None; r.tile_units.len()];
                paths.extend(r.map_ai.iter().cloned());
                (units, paths)
            }
            Some(m) => {
                let r = &self.stage.rooms[m];
                let units: Vec<[i32; 5]> = r.units.iter().chain(&r.preset_units).copied().collect();
                let mut paths = vec![None; r.units.len()];
                paths.extend(r.preset_map_ai.iter().cloned());
                paths.resize(units.len(), None);
                (units, paths)
            }
        };
        for (index, &[kind, class, mode, x, y]) in units.iter().enumerate() {
            let at = [x + origin[0], y + origin[1]];
            // Any non-monster preset of the gibbet's class marks the Uber bosses' spot; the last
            // one wins.
            if level == UBER_TRISTRAM && kind != MONSTER && class == 0x1a {
                gibbet = Some(at);
            }
            match kind {
                MONSTER => {}
                OBJECT => {
                    match level {
                        UBER_TRISTRAM if matches!(class, 0x10c | 0x1a | 0x10d) => continue,
                        MATRONS_DEN if class == 0x18d => {
                            bosses.push((LILITH, at));
                            continue;
                        }
                        FURNACE_OF_PAIN if class == 0x18d => {
                            bosses.push((UBER_IZUAL, at));
                            continue;
                        }
                        FORGOTTEN_SANDS => {
                            if class == 0x192 {
                                continue;
                            }
                            self.uber_quest_object_count = self.uber_quest_object_count.wrapping_add(1);
                            if self.uber_quest_object_count == (self.init_seed_low % 3) + 3 {
                                // Uber Duriel stands at the room origin regardless of the object's
                                // position.
                                bosses.push((UBER_DURIEL, origin));
                                continue;
                            }
                        }
                        _ => {}
                    }
                    // The native Summit objects are ordinary objects beyond the legacy placeholders.
                    let unit = match class {
                        0x23d => None,
                        c if c > 0x23d && !self.tables.summit_object(c) => self.init_unit_object(class, at, room, mode)?,
                        _ => Some(self.create_object(class, at, room, mode)?),
                    };
                    if let Some(unit) = unit {
                        self.units[unit].resurrect = true;
                        if let Some(path) = map_ai.get_mut(index).and_then(Option::take) {
                            self.object_map_ai.push((self.units[unit].guid as u32, path));
                        }
                    }
                }
                WARP => {
                    self.new_unit(WARP, class, at, room, mode);
                }
                _ => return Err(unsupported("Blood Moor preset unit type")),
            }
        }
        // Uber Tristram skips all DS1 preset monsters.
        if level == UBER_TRISTRAM {
            if let Some(at) = gibbet {
                for boss in [UBER_MEPHISTO, UBER_BAAL, UBER_DIABLO] {
                    self.spawn_uber_preset_boss(room, at, boss)?;
                }
            }
            return Ok(());
        }
        for (index, &[kind, class, mut mode, x, y]) in units.iter().enumerate() {
            if kind != MONSTER {
                continue;
            }
            let mut at = [x + origin[0], y + origin[1]];
            let path = map_ai.get_mut(index).and_then(Option::take);
            // Codes beyond MonStats select SuperUniques and then MonPlace entries. Transfer the
            // preset path to the returned unit.
            let normal = self.tables.monsters.len() as i32;
            if class >= normal {
                let code = class - normal - self.tables.super_uniques.len() as i32;
                let unit = if code < 0 {
                    self.spawn_super_unique(room, at, class - normal)?
                } else {
                    self.spawn_place_code(room, at, mode, code)?
                };
                if let Some(unit) = unit {
                    // Mark the returned unit for resurrection.
                    self.units[unit].resurrect = true;
                    let data = self.spawn_data(unit);
                    data.source = SpawnSource::Preset;
                    if path.is_some() {
                        data.map_ai = path;
                    }
                }
                continue;
            }
            // The game's Siege quest selects the catapult and spotter variants on every difficulty.
            let class = match (level, class) {
                (BLOODY_FOOTHILLS, 0x1f2) if self.quest_view.act45.a5q1_not_intro => 0x1f3,
                (BLOODY_FOOTHILLS, 0x205) if self.quest_view.act45.a5q1_not_intro => 0x206,
                (BLOODY_FOOTHILLS, 0x1c5 | 0x211) if self.difficulty > 0 => continue,
                _ => class,
            };
            // A missing replacement row or a critter produces no collision-aware spawn.
            if class >= normal {
                continue;
            }
            let row = self.tables.monster(class)?;
            if row.critter {
                continue;
            }
            // Both placement attempts use the subtile west of the door marker. A retired
            // Rescue quest leaves the door in its final broken state.
            if class == PRISON_DOOR {
                at[0] -= 1;
                if !self.quest_view.act45.a5q2_not_intro {
                    mode = MODE_DEAD;
                }
            }
            let flags = if row.flags[2] & 4 != 0 { 8 } else { 0 };
            let obj_col = row.obj_col;
            let mut unit = self.create_monster(room, None, at, class, mode, -1, flags, None)?;
            if unit.is_none() && can_retry_spawn(class) {
                unit = self.create_monster(room, None, at, class, mode, 4, flags, None)?;
            }
            // Skip monsters without a free cell. Wall-window classes often fail because they never
            // retry.
            let Some(unit) = unit else { continue };
            // A retry can move the door. Place its blocker at the final position before
            // processing the next preset, leaving the door itself as the preset unit.
            if obj_col && let Some((_, object)) = BARRICADE_PAIRS.into_iter().find(|&(door, _)| door == class) {
                self.create_object(object, self.units[unit].position, room, 0)?;
            }
            // Mark every returned unit as initialized and eligible for resurrection.
            self.units[unit].resurrect = true;
            if let Some(monster) = &mut self.units[unit].monster {
                monster.source = SpawnSource::Preset;
                monster.map_ai = path;
            }
        }
        for (boss, at) in bosses {
            self.spawn_uber_preset_boss(room, at, boss)?;
        }
        Ok(())
    }

    /// Spawn a Pandemonium Event Uber boss in Neutral at `at`, or within four rings of it when
    /// the cell is taken (Uber Baal and Uber Diablo beside Uber Mephisto in Uber Tristram).
    fn spawn_uber_preset_boss(&mut self, room: usize, at: [i32; 2], class: i32) -> io::Result<()> {
        let mut unit = self.create_monster(room, None, at, class, 1, -1, 0, None)?;
        if unit.is_none() {
            unit = self.create_monster(room, None, at, class, 1, 4, 0, None)?;
        }
        if let Some(unit) = unit.filter(|&u| u != usize::MAX) {
            self.units[unit].resurrect = true;
            let data = self.spawn_data(unit);
            data.source = SpawnSource::Preset;
        }
        Ok(())
    }

    /// Resolve a MonPlace code. Codes 2, 0x18 and 0x1a spawn without returning a unit. Unhandled
    /// codes and 0x19, 0x1b and 0x1c spawn nothing.
    fn spawn_place_code(&mut self, room: usize, at: [i32; 2], mode: i32, code: i32) -> io::Result<Option<usize>> {
        let level = self.level_id(room);
        let monster = |unit: Option<usize>| unit.filter(|&u| u != usize::MAX);
        let (class, mode) = match code {
            10 | 11 => {
                // Start from the base of class 0x105 and follow the difficulty chain.
                let steps = match level {
                    SPIDER_FOREST | GREAT_MARSH | FLAYER_JUNGLE => 1,
                    A3_SEWERS_LEVEL1 | A3_SEWERS_LEVEL2 => 2,
                    _ => 0,
                };
                let flags = if code == 10 { 4 } else { 0 };
                let class = self.class_by_difficulty(0x105, steps);
                return Ok(monster(self.create_monster(room, None, at, class, mode, -1, flags, None)?));
            }
            5 => return Ok(monster(self.create_monster(room, None, at, 0x10b, mode, -1, 0, None)?)),
            4 => return Ok(monster(self.create_monster(room, None, at, 0x10a, mode, -1, 0, None)?)),
            8 => return Ok(monster(self.create_monster(room, None, at, 0x11c, mode, -1, 8, None)?)),
            2 => {
                // Spawn a unique pack at a random room position without a champion roll. Discard
                // its return value.
                if let Some(class) = self.roll_umon(room)? {
                    self.spawn_unique_pack(room, None, class, false)?;
                }
                return Ok(None);
            }
            3 => {
                let Some(class) = self.roll_umon(room)? else {
                    return Ok(None);
                };
                let Some(unit) = monster(self.create_monster(room, None, at, class, mode, -1, 0, None)?) else {
                    return Ok(None);
                };
                self.add_unique_modifier(unit, 0x10)?;
                self.set_minions_for_boss(None, class, unit)?;
                return Ok(Some(unit));
            }
            0x18 | 0x1a => {
                if self.difficulty > 0 {
                    return Ok(None);
                }
                let class = match code {
                    0x18 if level == BLOODY_FOOTHILLS => 0x211,
                    0x18 => 0x1ec,
                    _ => 0x1c5,
                };
                let class = self.tables.level_monster(level, class);
                self.spawn_monster_group(room, class, at)?;
                return Ok(None);
            }
            0x11 => (0x13, mode),
            0x12 => (0x3a, mode),
            0x16 => (0x8d, mode),
            0x17 => (0x116, mode),
            0x1d => (0x1c5, 12),
            0x1e => (if level == BLOODY_FOOTHILLS { 0x211 } else { 0x1ec }, 12),
            0x1f => (0x20a, 12),
            0x20 => (0x1b6, 12),
            _ => return Ok(None),
        };
        let class = validate_spawn_for_level(&self.tables, self.tables.level_monster(level, class), level);
        let row = self.tables.monster(class)?;
        let flags = if row.flags[2] & 4 != 0 { 8 } else { 0 };
        let mut unit = monster(self.create_monster(room, None, at, class, mode, -1, flags, None)?);
        if unit.is_none() {
            unit = monster(self.create_monster(room, None, at, class, mode, 4, flags, None)?);
        }
        let Some(unit) = unit else {
            return Ok(None);
        };
        if class == 0x1b6 {
            // Schedule event 7 after 250 to 299 frames.
            let delay = self.units[unit].seed.draw_below(50) + 250;
            self.spawn_data(unit).rolled_preset_delay = true;
            let guid = self.units[unit].guid as u32;
            self.hooks.push((guid, PopulationHook::Event(7, delay)));
        }
        Ok(Some(unit))
    }

    /// Follow `steps` links from `BaseId`, stopping on the first link past MonStats. A missing
    /// starting row returns -1.
    fn class_by_difficulty(&self, class: i32, steps: i32) -> i32 {
        let Ok(row) = self.tables.monster(class) else {
            return -1;
        };
        let mut class = row.base;
        let mut row = row;
        for _ in 0..steps {
            class = row.next_in_class;
            match self.tables.monster(class) {
                Ok(next) => row = next,
                Err(_) => return class,
            }
        }
        class
    }

    /// With both group bounds set, use the position's room region for the first spawn at radius -1.
    /// Draw an inclusive group size and place the remaining members at radius three.
    fn spawn_monster_group(&mut self, room: usize, class: i32, at: [i32; 2]) -> io::Result<Option<usize>> {
        let [min, max] = self.tables.monster(class)?.group;
        if min == 0 || max == 0 || max < min {
            return Ok(None);
        }
        let coord = self.coord_at_subtile(room, at)?;
        let Some(unit) = self.create_monster(room, coord, at, class, 1, -1, 0, None)?.filter(|&u| u != usize::MAX) else {
            return Ok(None);
        };
        let count = self.group_draw(unit, max - min + 1) + min - 1;
        for _ in 0..count {
            let (leader_room, position) = (self.units[unit].room, self.units[unit].position);
            self.create_monster(leader_room, coord, position, class, 1, 3, 0, Some(unit))?;
        }
        Ok(Some(unit))
    }
}

/// A [`MoorPopulation`] room supplies placement with shared and local seeds, collision, object
/// creation and level counters.
struct RoomHost<'p, 't> {
    population: &'p mut MoorPopulation<'t>,
    room: usize,
    wild: usize,
}

impl PopulateHost for RoomHost<'_, '_> {
    fn control(&mut self) -> &mut ControlStream {
        &mut self.population.control
    }
    fn room_seed(&mut self) -> &mut Seed {
        self.population.room_seed(self.room)
    }
    fn coords(&self) -> [i32; 4] {
        let (origin, size, _) = self.population.geometry(self.room);
        [origin[0] * 5, origin[1] * 5, size[0] * 5, size[1] * 5]
    }
    fn check_vector(&mut self, at: [i32; 2], size: [i32; 2], mask: u16) -> u16 {
        self.population.check_vector(self.room, at, size, mask)
    }
    fn object(&self, class: i32) -> io::Result<PopulateObject> {
        let row = self.population.tables.object(class)?;
        Ok(PopulateObject {
            size: row.size,
            space: row.space,
            orientation: row.orientation,
            parm1: row.parm[1],
            selectable: row.selectable,
        })
    }
    fn create(&mut self, class: i32, at: [i32; 2]) -> io::Result<usize> {
        self.population.create_object(class, at, self.room, 0)
    }
    fn mode(&self, unit: usize) -> usize {
        self.population.units[unit].mode as usize
    }
    fn position(&self, unit: usize) -> [i32; 2] {
        self.population.units[unit].position
    }
    fn set_targetable(&mut self, unit: usize, targetable: bool) {
        if let Some(object) = self.population.units[unit].object.as_mut() {
            object.selectable = i32::from(targetable);
        }
    }
    fn shrine(&self, unit: usize) -> i32 {
        self.population.units[unit].object.as_ref().map_or(0, |o| o.shrine)
    }
    fn set_shrine(&mut self, unit: usize, shrine: i32) {
        if let Some(object) = self.population.units[unit].object.as_mut() {
            object.shrine = shrine;
        }
    }
    fn set_class(&mut self, unit: usize, class: i32) {
        self.population.units[unit].class = class;
    }
    fn select_random_shrine_type(&mut self, level: u32, category: u8) -> io::Result<i32> {
        self.population.select_random_shrine_type(level, category).map(|id| id as i32)
    }
    fn level_rng(&mut self) -> &mut LevelObjectRng {
        &mut self.population.wild[self.wild].objects
    }
}

impl super::themes::ThemeHost for RoomHost<'_, '_> {
    fn spawn_grid_item(&mut self, at: [i32; 2]) {
        let shifted = [at[0] + 2, at[1] + 3];
        let mut point = if self.population.better(self.room, shifted).is_some() { shifted } else { at };
        let field = self.population.field.clone();
        let path = field.as_deref().map(|field| FieldPath { field, origin: at, mask: 0x801 });
        if let Some(spawn_room) = get_free_coordinates_in(self.population, Some(self.room), &mut point, path, 1, 0x3e01, true, 0x32, 1) {
            self.population.grid_items.push((spawn_room, point));
        }
    }
}

/// Region index and rectangle converted to subtiles for spawning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Coord {
    slot: (usize, usize),
    index: i32,
    rect: [i32; 4],
}

impl Coord {
    fn new(room: usize, slot: usize, entry: CoordEntry) -> Self {
        Self { slot: (room, slot), index: entry.index, rect: entry.rect.map(|v| v * 5) }
    }
}

/// Level IDs used by the spawn rules.
const BLACK_MARSH: i32 = 6;
const TAMOE_HIGHLAND: i32 = 7;
const PIT_LEVEL1: i32 = 12;
const PIT_LEVEL2: i32 = 16;
const BLOODY_FOOTHILLS: i32 = 110;
/// Levels that advance MonPlace codes 10 and 11 farther along `NextInClass`.
const SPIDER_FOREST: i32 = 76;
const GREAT_MARSH: i32 = 77;
const FLAYER_JUNGLE: i32 = 78;
const A3_SEWERS_LEVEL1: i32 = 92;
const A3_SEWERS_LEVEL2: i32 = 93;

/// Select Fallen (base 0x13) and Zombie (base 0x3a) variants for Black Marsh, Tamoe Highland and
/// the Pit.
fn validate_spawn_for_level(tables: &PopulationTables, class: i32, level: i32) -> i32 {
    let base = tables.monster(class).map_or(class, |m| m.base);
    let size = tables.monsters.len() as i32;
    if base < 0 || base >= size {
        return class;
    }
    let pick = |id: i32| if size <= id { -1 } else { id };
    match (base, level) {
        (0x3a, BLACK_MARSH | TAMOE_HIGHLAND) => pick(0x3b),
        (0x3a, PIT_LEVEL1 | PIT_LEVEL2) => pick(0x3c),
        (0x13, BLACK_MARSH) => pick(0x14),
        (0x13, TAMOE_HIGHLAND | PIT_LEVEL1 | PIT_LEVEL2) => pick(0x15),
        _ => class,
    }
}

/// Initial alignment refreshes living monsters to their interaction size before the next
/// spawn probe. Only dead ghosts retain the path's initial pattern without presence.
fn collision_pattern(row: &MonsterRow, dead: bool) -> i32 {
    if dead && row.base == 0x26 {
        return PATTERN_SMALL_NO_PRESENCE;
    }
    let in_town = row.flags[1] & 1 != 0 || row.flags[1] & 4 != 0;
    let interact = row.flags[1] & 2 != 0;
    interact_size(row.size_x, in_town && !interact)
}

/// A Vis bit whose level warp is set.
fn vis_warp(flags: u32, level_warps: &[i32; 8]) -> bool {
    (0..8).any(|slot| flags & (0x10 << slot) != 0 && level_warps[slot] != -1)
}

impl FreeCells for MoorPopulation<'_> {
    type Room = usize;
    fn free_better_room(&mut self, room: Option<usize>, x: i32, y: i32) -> Option<usize> {
        self.better(room?, [x, y])
    }
    fn block_all_width(&mut self, room: Option<usize>, x: i32, y: i32, size: i32, mask: u16) -> u16 {
        match room {
            Some(room) => self.block_width(room, [x, y], size, mask),
            None => NO_ROOM,
        }
    }
    fn cell_mask_or_blocked(&mut self, room: Option<usize>, x: i32, y: i32, mask: u16) -> u16 {
        match room {
            Some(room) => self.cell_or_invalid(room, [x, y], mask),
            None => NO_ROOM,
        }
    }
}
