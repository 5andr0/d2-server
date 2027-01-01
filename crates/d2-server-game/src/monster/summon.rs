//! Summon placement, pet limits, monster ownership, equipment and ally updates.

use std::io;
use std::sync::Arc;

use crate::monster::ai::{ModeChange, NO_OWNER};
use crate::monster::live::{MonsterTraits, SpawnSpec, attach_monster_path, push_live_monster, quest_hooks};
use crate::live_handoff::{ClassTables, LiveGame};
use super::skill_sor::UnitEvent;
use crate::monster::states::StatList;
use super::*;
use crate::item::generate::{GenContext, ItemUnits, create_item_instance, flag as item_flag, mode as item_mode, stat as item_stat};
use crate::item::ground::Loot;
use crate::item::skill_select::OWN;
use crate::item::statlist::{UnitRef, unit_type as statlist_type};
use crate::preset_resources::act1_town::moor_border::room_population::PopulationHook;
use crate::preset_resources::monequip::{BLANK, InitEquipment, ReservedItem, Row as EquipRow};
pub(crate) use crate::preset_resources::monequip::Request as SummonItem;

#[path = "pet_departure.rs"]
mod pet_departure;

/// Pet type record size.
const PETTYPE_STRIDE: usize = 0xE0;
/// Item stat record size and event column offsets.
const ITEMSTATCOST_STRIDE: usize = 0x144;
const ITEMSTATCOST_EVENTS: usize = 0x48;
/// Difficulty record size and AI curse divisor.
const DIFFICULTY_STRIDE: usize = 0x58;
const AI_CURSE_DIVISOR: usize = 0x1C;
/// Overlay record size.
const OVERLAY_STRIDE: usize = 0x84;
/// Pet type flags for travel and party updates.
const PETTYPE_WARP: u8 = 1;
const PETTYPE_RANGE: u8 = 2;
const PETTYPE_PARTYSEND: u8 = 4;
/// State flag 0x21 excludes corpses from selection.
const STATES_FLAG_UDEAD: u32 = 0x21;
/// MonStats `inventory` (flag byte 3 bit 0).
const MONFLAG_INVENTORY: usize = 24;
/// Broadcast ally and party information 250 frames after placement and every 30 frames afterward.
pub(crate) const EVENT_ALLY_INFO: u8 = 0xB;
pub(crate) const ALLY_INFO_FIRST: u32 = 250;
const ALLY_INFO_PERIOD: u32 = 30;

/// Monster type bits.
pub(crate) mod montype {
    pub(crate) const SUPERUNIQUE: u16 = 2;
    pub(crate) const CHAMPION: u16 = 4;
    pub(crate) const UNIQUE: u16 = 8;
    pub(crate) const MINION: u16 = 16;
}

/// Summon flags for loot, experience and revival.
pub(crate) mod uflag {
    pub(crate) const NOTC: u32 = 1;
    pub(crate) const NOXP: u32 = 2;
    pub(crate) const ISREVIVE: u32 = 4;
    /// A hireling loaded dead retains this flag until resurrection, independently of animation
    /// mode.
    pub(crate) const ISDEAD: u32 = 8;
}

/// Missing units and units flagged dead count as dead in any mode. Otherwise check the player or
/// monster death modes. Other unit types count as dead.
pub(crate) fn check_for_mode_zero_death(st: &crate::monster::live::State, unit: UnitId) -> bool {
    let Some(u) = st.units.get(unit as usize) else { return true };
    if st.combat.summon.has_flag(unit, uflag::ISDEAD) {
        return true;
    }
    match u.kind {
        crate::monster::ai::UNIT_PLAYER => matches!(u.mode, pmode::DEATH | pmode::DEAD),
        crate::monster::ai::UNIT_MONSTER => matches!(u.mode, crate::monster::ai::mode::DEATH | crate::monster::ai::mode::DEAD),
        _ => true,
    }
}

pub(crate) const STATE_VALKYRIE: u32 = 93;
pub(crate) const STATE_REVIVE: u32 = 96;
pub(crate) const STATE_SKEL_MASTERY: u32 = 97;
/// `sourceunit`: the stored owner as a state with `source_unit_type` and `source_unit_id`.
pub(crate) const STATE_SOURCE_UNIT: u32 = 98;
pub(crate) const STAT_SOURCE_UNIT_TYPE: u32 = 353;
pub(crate) const STAT_SOURCE_UNIT_ID: u32 = 354;
/// Monster decision timer.
pub(crate) const EVENT_AI_THINK: u8 = 2;
/// Timer for unique modifier events.
pub(crate) const EVENT_UMOD: u8 = 7;
/// Modifier 21 handles minion death.
const UMOD_MINION_DEATH: u8 = 0x15;
/// Modifier 31 triggers the fixed-damage explosion on Fire Golem death.
pub(crate) const UMOD_CORPSE_EXPLODE_FIXED: u8 = 0x1F;
/// Monster base class for Fire Golems.
pub(crate) const CLASS_FIRE_GOLEM: i32 = 0x124;

const STAT_FIRERESIST: u32 = 39;
const STAT_LIGHTRESIST: u32 = 41;
const STAT_COLDRESIST: u32 = 43;
const STAT_POISONRESIST: u32 = 45;
const STAT_ABSORBFIRE_PERCENT: u32 = 142;
const STAT_ABSORBLIGHT_PERCENT: u32 = 144;
const STAT_ABSORBCOLD_PERCENT: u32 = 148;
pub(crate) const STAT_PASSIVE_SUMMON_RESIST: u32 = 349;

/// Skeleton appearance by mastery level 0 through 10, ordered by head, shield, torso, two special
/// components, legs, arms and right hand.
pub(crate) const SKELETON_COMPONENTS: [[u8; 9]; 11] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 1, 0, 0, 0, 0, 0, 0, 1],
    [0, 1, 0, 0, 0, 0, 0, 1, 1],
    [1, 1, 0, 0, 0, 0, 1, 1, 2],
    [1, 1, 0, 0, 0, 0, 1, 1, 2],
    [1, 1, 1, 0, 0, 1, 1, 1, 3],
    [2, 2, 1, 0, 0, 1, 1, 1, 3],
    [2, 2, 1, 0, 0, 1, 1, 2, 4],
    [2, 3, 1, 0, 0, 1, 2, 2, 4],
    [2, 3, 1, 0, 0, 1, 2, 2, 4],
];

/// Pet type settings.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PetTypeRow {
    pub(crate) group: i16,
    pub(crate) pool: i32,
    pub(crate) basemax: i16,
    /// Flag byte 4 (`warp`, `range`, `partysend`, `unsummon`, `automap`, `drawhp`).
    pub(crate) flags: u8,
}

/// Purchased item flag.
pub(super) const ITEMFLAG_BOUGHT: u32 = 0x2;
/// Monster item flag.
pub(crate) const ITEMFLAG_MONSTER: u32 = 0x1000;

/// Shared item generation stream and unique spawn tracking.
pub(super) struct LootItemUnits<'a>(pub(super) &'a mut Loot);

impl ItemUnits for LootItemUnits<'_> {
    fn create_item_unit(&mut self) -> (u32, crate::seed::Seed, crate::seed::Seed) {
        self.0.create_item_unit()
    }

    fn unique_spawn(&mut self) -> Option<&mut [u32]> {
        Some(&mut self.0.unique_spawn)
    }
}

/// The item was allocated during placement. Keep unique filtering on the
/// live game even when the item seeds come from a reservation.
struct ReservedUnits<'a>(Option<ReservedItem>, &'a mut [u32]);

impl ItemUnits for ReservedUnits<'_> {
    fn create_item_unit(&mut self) -> (u32, crate::seed::Seed, crate::seed::Seed) {
        let item = self.0.take().expect("one item per reservation");
        (item.guid, crate::seed::Seed::from_initial(item.init_seed), crate::seed::Seed::from_initial(item.mod_seed))
    }

    fn unique_spawn(&mut self) -> Option<&mut [u32]> {
        Some(&mut *self.1)
    }
}

/// The summon tables.
#[derive(Clone, Default)]
pub(crate) struct SummonRules {
    pub(super) bind: Arc<skill_bind::BindRules>,
    pub(super) consume: BTreeMap<skill_demons::Species, Vec<(u32, u16, Vec<u8>)>>,
    pub(crate) pet_types: Vec<PetTypeRow>,
    /// Additional (stat, formula) pairs for native summon skills, slots 6 through 14.
    pub(super) native_passives: Vec<[(i32, i32); 9]>,
    /// `itemevent1`, `itemevent2`, `itemeventfunc1`, `itemeventfunc2` per ItemStatCost row.
    pub(crate) stat_events: Vec<[i16; 4]>,
    /// Item stat flag bit 9 marks changes that affect animation speed.
    pub(crate) anim_stats: Vec<bool>,
    /// `AiCurseDivisor` per difficulty.
    pub(crate) curse_divisor: Vec<i32>,
    /// Number of monster classes.
    pub(crate) monstats_count: i32,
    /// The monster class tables a summon's rules are read from.
    pub(crate) classes: Option<Arc<ClassTables>>,
    /// Number of overlay rows.
    pub(crate) overlay_count: i32,
    /// The montype equivalence matrix.
    pub(crate) mon_types: crate::monster::mon_type::MonTypes,
}

impl std::fmt::Debug for SummonRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SummonRules")
            .field("pet_types", &self.pet_types.len())
            .field("stat_events", &self.stat_events.len())
            .field("curse_divisor", &self.curse_divisor)
            .field("monstats_count", &self.monstats_count)
            .field("classes", &self.classes.is_some())
            .finish()
    }
}

pub(super) fn native_passives(bytes: &[u8]) -> io::Result<Vec<[(i32, i32); 9]>> {
    use crate::item::tables::{i16_at, i32_at};

    const STRIDE: usize = 0x90;
    let (_, rows) = crate::preset_resources::table_records(bytes, "skills_ext.bin", STRIDE)?;
    Ok(rows.chunks_exact(STRIDE).map(|row| {
        std::array::from_fn(|k| (i32::from(i16_at(row, 0x48 + k * 2)), i32_at(row, 0x5C + k * 4)))
    }).collect())
}

/// pettype.bin, MonStats, ItemStatCost, DifficultyLevels and montype.bin through the monster class
/// tables.
pub(crate) fn load_tables(rules: &mut SummonRules, archives: &mut crate::data_source::DataSource) -> io::Result<()> {
    let native = archives.is_native_d2r();
    let mut read = |member: &str| -> io::Result<Vec<u8>> {
        Ok(archives
            .read_gameplay(member)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, member.to_string()))?
            .bytes)
    };
    let pettype = read(r"data\global\excel\pettype.bin")?;
    rules.native_passives = if native {
        native_passives(&read(r"data\global\excel\skills_ext.bin")?)?
    } else {
        Vec::new()
    };
    let isc = read(r"data\global\excel\itemstatcost.bin")?;
    let difficulty = read(r"data\global\excel\difficultylevels.bin")?;
    let monstats = read(r"data\global\excel\monstats.bin")?;
    let monstats2 = read(r"data\global\excel\monstats2.bin")?;
    let (_, rows) = crate::preset_resources::table_records(&pettype, "pettype.bin", PETTYPE_STRIDE)?;
    rules.pet_types = rows
        .chunks_exact(PETTYPE_STRIDE)
        .map(|r| PetTypeRow { pool: 0, group: i16::from_le_bytes([r[8], r[9]]), basemax: i16::from_le_bytes([r[0xA], r[0xB]]), flags: r[4] })
        .collect();
    rules.overlay_count = crate::preset_resources::table_records(&read(r"data\global\excel\overlay.bin")?, "overlay.bin", OVERLAY_STRIDE)?.0;
    rules.mon_types = crate::monster::mon_type::MonTypes::parse(&read(crate::monster::mon_type::MONTYPE_MEMBER)?)?;
    let (_, rows) = crate::preset_resources::table_records(&isc, "itemstatcost.bin", ITEMSTATCOST_STRIDE)?;
    rules.stat_events = rows
        .chunks_exact(ITEMSTATCOST_STRIDE)
        .map(|r| {
            let at = |k: usize| i16::from_le_bytes([r[ITEMSTATCOST_EVENTS + 2 * k], r[ITEMSTATCOST_EVENTS + 2 * k + 1]]);
            [at(0), at(1), at(2), at(3)]
        })
        .collect();
    rules.anim_stats = rows.chunks_exact(ITEMSTATCOST_STRIDE).map(|r| r[5] & 2 != 0).collect();
    let (_, rows) = crate::preset_resources::table_records(&difficulty, "difficultylevels.bin", DIFFICULTY_STRIDE)?;
    rules.curse_divisor = rows
        .chunks_exact(DIFFICULTY_STRIDE)
        .map(|r| i32::from_le_bytes(r[AI_CURSE_DIVISOR..AI_CURSE_DIVISOR + 4].try_into().unwrap()))
        .collect();
    rules.monstats_count = crate::monster::monstats::MonStatsTable::parse(&monstats, &monstats2)?.len() as i32;
    rules.classes = Some(Arc::new(ClassTables::read(archives)?));
    if archives.is_native_d2r() {
        super::skill_demons::load_demons(rules, archives)?;
    }
    Ok(())
}

/// Pet limit and GUIDs for one type, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PetList {
    pub(crate) max: i32,
    pub(crate) pets: Vec<u32>,
}

/// Summon events recorded alongside packet output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SummonEvent {
    /// A summoned monster entered the area.
    Spawn { frame: u32, owner: UnitId, unit: UnitId, class: i32, guid: u32, at: (i32, i32) },
    /// A 0x7A packet (action 1 add, 0 remove).
    Pet { frame: u32, action: u8, pet_type: u8, guid: u32, owner: u32 },
    /// Unit removed from the area.
    Freed { frame: u32, unit: UnitId },
    /// A 0x7F ally packet of a pet to its owner's client.
    Ally { frame: u32, owner: UnitId, guid: u32, life: u16, area: u16 },
    /// Equipment request and resulting item GUID. Missing tables or failed equipment leave the
    /// GUID unset.
    Equip { frame: u32, unit: UnitId, item: SummonItem, guid: Option<u32> },
    /// Monster minion list changed.
    Minion { frame: u32, owner: UnitId, guid: u32, added: bool },
}

/// An object's target flag can stay clear after its opening animation ends.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SkillObject {
    pub(crate) pos: (i32, i32),
    pub(crate) targetable: bool,
}

/// The per-area summon state.
#[derive(Clone, Debug, Default)]
pub(crate) struct SummonState {
    /// Uber boss death and quest object tracking for the final drop.
    pub(crate) uber_deaths: [bool; 3],
    /// Player pet lists indexed by type.
    pub(crate) pets: BTreeMap<UnitId, Vec<PetList>>,
    /// Pet skills in acquisition order. Learned ranks and equipment grants share owner OWN.
    skill_order: BTreeMap<UnitId, Vec<(i32, u32)>>,
    /// Hirelings already killed and retained for revival.
    pub(crate) merc_dying: BTreeSet<UnitId>,
    /// Owner type and GUID. Use [`Ctx::store_owner`] to keep the source state synchronized.
    pub(crate) stored_owner: BTreeMap<UnitId, UnitId>,
    /// Runtime alignment overrides (0 hostile, 1 allied, 2 neutral).
    pub(crate) alignment: BTreeMap<UnitId, i32>,
    /// `uflag` bits per unit.
    pub(crate) flags: BTreeMap<UnitId, u32>,
    /// Removed units.
    pub(crate) freed: BTreeSet<UnitId>,
    /// Summons skip the first-reveal AI wakeup.
    pub(crate) summoned: BTreeSet<UnitId>,
    /// Current Necromancer pet by owner.
    pub(crate) necro_pet: BTreeMap<UnitId, u32>,
    /// Unique modifiers by unit.
    pub(crate) umods: BTreeMap<UnitId, Vec<u8>>,
    /// Frame of the last unique lightning burst.
    pub(crate) lightning_frame: BTreeMap<UnitId, u32>,
    /// Defer missile modifiers until the caller finishes initializing the new missile.
    pub(crate) defer_missile_umod: bool,
    /// Overlay applied to each summon.
    pub(crate) overlays: BTreeMap<UnitId, i32>,
    /// Player target slots stay fixed until departure, even when an earlier slot opens.
    player_heads: [Option<UnitId>; 8],
    /// Followers behind each player, newest first.
    pub(crate) player_nodes: BTreeMap<usize, Vec<UnitId>>,
    /// Alternate AI target mode and GUID.
    pub(crate) switch_ai: BTreeMap<UnitId, (i32, u32)>,
    pub(crate) log: Vec<SummonEvent>,
    /// Monster type bits assigned after spawning.
    pub(crate) mon_type: BTreeMap<UnitId, u16>,
    /// Minion GUIDs by monster owner, newest first.
    pub(crate) minions: BTreeMap<UnitId, Vec<u32>>,
    /// Equipment assigned to each summon.
    pub(crate) items: BTreeMap<UnitId, Vec<SummonItem>>,
    /// Last reported pet life percentage and skipped update count, both initially zero.
    pub(crate) life_sent: BTreeMap<UnitId, (i32, u8)>,
    /// Targeted ground item for skills such as Iron Golem.
    pub(crate) item_target: BTreeMap<UnitId, u32>,
    /// Monster inventory indexed by body location.
    pub(crate) equipment: BTreeMap<UnitId, Vec<crate::item::generate::Item>>,
    /// Object targeted by Telekinesis.
    pub(crate) object_target: BTreeMap<UnitId, u32>,
    /// Static objects supplied by the host at the time of a skill command.
    pub(crate) skill_objects: BTreeMap<u32, SkillObject>,
    /// Object interactions queued for the host by Telekinesis.
    pub(crate) object_operates: Vec<(UnitId, u32)>,
    /// Completed Telekinesis requests for the encounter report.
    pub(crate) telekinesis_done: Vec<(usize, u32)>,
    /// Poison applications and regeneration ticks.
    pub(crate) poison_log: Vec<super::poison::PoisonEvent>,
    /// Original spawn metadata for restored bound demons so re-saving preserves record fields.
    pub(crate) bound_origin: BTreeMap<UnitId, super::bound_demon::BoundDemonOrigin>,
}

impl CombatState {
    /// Restore hard ranks in class order and keep a grant's place when it gains a hard point.
    pub(crate) fn set_player_skill(&mut self, player: UnitId, skill: i32, level: i32) {
        self.skill_levels.entry(player).or_default().insert(skill, level);
        if self.rules.as_ref().and_then(|r| r.skills.get(skill as usize)).is_some_and(|r| r.pettype as i8 > 0) {
            let order = self.summon.skill_order.entry(player).or_default();
            if !order.contains(&(skill, OWN)) {
                order.push((skill, OWN));
            }
        }
    }

    /// An equipment rebuild may visit existing items in a different order. Only new entries
    /// append, and losing the last source unlinks the entry even between two full refreshes.
    pub(crate) fn sync_pet_skills(&mut self, player: UnitId, equipment: impl Iterator<Item = (i32, u32)>) {
        let Some(rules) = &self.rules else { return };
        let learned = self.skill_levels.get(&player).into_iter().flat_map(|m| m.keys().map(|&id| (id, OWN)));
        let active: Vec<_> = learned
            .chain(equipment)
            .filter(|&(id, _)| rules.skills.get(id as usize).is_some_and(|r| r.pettype as i8 > 0))
            .collect();
        if active.is_empty() {
            self.summon.skill_order.remove(&player);
            return;
        }
        let order = self.summon.skill_order.entry(player).or_default();
        order.retain(|entry| active.contains(entry));
        for entry in active {
            if !order.contains(&entry) {
                order.push(entry);
            }
        }
    }
}

impl SummonState {
    pub(crate) fn set_skill_object(&mut self, guid: u32, pos: (i32, i32), targetable: bool) {
        self.skill_objects.insert(guid, SkillObject { pos, targetable });
    }

    pub(super) fn remove_charged_skill(&mut self, player: UnitId, skill: i32, item: u32) {
        if let Some(order) = self.skill_order.get_mut(&player) {
            order.retain(|&entry| entry != (skill, item));
        }
    }

    pub(crate) fn has_flag(&self, unit: UnitId, flag: u32) -> bool {
        self.flags.get(&unit).is_some_and(|f| f & flag != 0)
    }

    pub(crate) fn set_flag(&mut self, unit: UnitId, flag: u32, on: bool) {
        let f = self.flags.entry(unit).or_insert(0);
        if on {
            *f |= flag;
        } else {
            *f &= !flag;
        }
    }

    /// Find the pet type containing this GUID, returning zero if absent.
    pub(crate) fn owners_pet_type(&self, owner: UnitId, guid: u32) -> i32 {
        let Some(lists) = self.pets.get(&owner) else { return 0 };
        lists.iter().enumerate().skip(1).find(|(_, l)| l.pets.contains(&guid)).map_or(0, |(i, _)| i as i32)
    }

    pub(crate) fn track_player(&mut self, player: UnitId) {
        if let Some(slot) = self.player_heads.iter_mut().find(|head| head.is_none()) {
            *slot = Some(player);
        }
    }

    pub(crate) fn untrack_player(&mut self, player: UnitId) {
        if let Some(table) = self.player_table(player) {
            self.player_heads[table] = None;
            self.player_nodes.remove(&table);
        }
    }

    pub(crate) fn player_table(&self, player: UnitId) -> Option<usize> {
        self.player_heads.iter().position(|&head| head == Some(player))
    }

    pub(crate) fn player_head(&self, table: usize) -> Option<UnitId> {
        self.player_heads.get(table).copied().flatten()
    }

    /// Insert the unit immediately behind the player at the head of the table.
    fn create_unit_node(&mut self, unit: UnitId, table: usize) {
        if self.player_nodes.values().any(|l| l.contains(&unit)) {
            return;
        }
        self.player_nodes.entry(table).or_default().insert(0, unit);
    }
}

/// Apply a percentage to a summon stat.
pub(crate) fn apply_percent_inline(value: i32, pct: i32, hundred: i32) -> i32 {
    if hundred == 0 {
        return 0;
    }
    if value > 0x100000 {
        if value >> 4 < hundred {
            return (i64::from(pct) * i64::from(value) / i64::from(hundred)) as i32;
        }
        return (value / hundred).wrapping_mul(pct);
    }
    if pct > 0x10000 {
        if pct >> 4 < hundred {
            return (i64::from(pct) * i64::from(value) / i64::from(hundred)) as i32;
        }
        return (pct / hundred).wrapping_mul(value);
    }
    pct.wrapping_mul(value) / hundred
}

/// Parameters for spawning a skill's pet.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PetCast {
    pub(crate) owner: UnitId,
    pub(crate) class: i32,
    pub(crate) mode: u32,
    /// Bits 0 through 3 select explicit placement, a Necromancer pet, no ring retry and
    /// suppression of the revive flag.
    pub(crate) flags: u32,
    pub(crate) at: (i32, i32),
    pub(crate) pet_type: i32,
    pub(crate) skill_calc: i32,
    pub(crate) function_id: i32,
}

/// For pet updates, compute `level * level / 2 * 15` with integer arithmetic and apply the
/// unsigned cap of 50,000.
pub(crate) fn revive_cost(level: i32) -> u32 {
    let cost = level.wrapping_mul(level).wrapping_div(2).wrapping_mul(0xF) as u32;
    cost.min(50_000)
}

/// Packet 0x9B carries the hireling name ID followed by the revival cost.
pub(crate) fn revive_cost_packet(name_id: u16, cost: u32) -> Vec<u8> {
    let mut p = vec![0x9B];
    p.extend_from_slice(&name_id.to_le_bytes());
    p.extend_from_slice(&cost.to_le_bytes());
    p
}

pub(crate) fn pet_packet(action: u8, pet_type: u8, class: u16, owner: u32, guid: u32) -> Vec<u8> {
    let mut p = vec![0x7A, action, pet_type];
    p.extend_from_slice(&class.to_le_bytes());
    p.extend_from_slice(&owner.to_le_bytes());
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

impl Ctx<'_> {
    pub(super) fn summon_rules(&self) -> Option<&SummonRules> {
        self.st.combat.rules.as_ref().map(|r| &r.summon)
    }

    pub(super) fn pet_type_count(&self) -> i32 {
        self.summon_rules().map_or(0, |r| r.pet_types.len() as i32)
    }

    pub(super) fn monstats_count(&self) -> i32 {
        self.summon_rules().map_or(0, |r| r.monstats_count)
    }

    pub(super) fn summon_log(&mut self, event: SummonEvent) {
        self.st.combat.summon.log.push(event);
    }

    /// The area's class rules for a summon class, read on first use.
    pub(crate) fn ensure_class(&mut self, class: i32) -> bool {
        if self.st.rules.class.id == class || self.st.classes.iter().any(|r| r.class.id == class) {
            return true;
        }
        let Some(tables) = self.summon_rules().and_then(|r| r.classes.clone()) else { return false };
        let game = LiveGame { difficulty: self.st.rules.difficulty, expansion: self.st.rules.expansion, multiplayer: self.st.rules.multiplayer };
        match tables.rules(class, game) {
            Ok(rules) => {
                self.st.classes.push(rules);
                true
            }
            Err(_) => false,
        }
    }

    /// Resolve the summon class and mode. Missing classes return -1 and invalid modes default to
    /// 1.
    pub(super) fn summon_class(&self, skill_id: i32) -> (i32, u32) {
        let row = self.skill_row(skill_id);
        let count = self.monstats_count();
        if row.summon >= 0 && row.summon < count {
            let mode = if (0..0x10).contains(&row.summode) { row.summode as u32 } else { 1 };
            return (row.summon, mode);
        }
        (-1, 1)
    }

    /// Return the skill's pet type or zero for an invalid index.
    pub(super) fn summon_pet_type(&self, skill_id: i32) -> i32 {
        let t = self.skill_row(skill_id).pettype as u8 as i32;
        if t >= self.pet_type_count() { 0 } else { t }
    }

    /// Initialize a player's pet lists with base limits on first use.
    fn pet_lists(&mut self, owner: UnitId) -> &mut Vec<PetList> {
        if !self.st.combat.summon.pets.contains_key(&owner) {
            let rows = self.summon_rules().map(|r| r.pet_types.clone()).unwrap_or_default();
            let lists = rows
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    let max = i32::from(row.basemax);
                    // Type 1 accepts only a limit of one.
                    PetList { max: if i == 1 && max != 1 { 0 } else { max }, pets: Vec::new() }
                })
                .collect();
            self.st.combat.summon.pets.insert(owner, lists);
        }
        self.st.combat.summon.pets.get_mut(&owner).unwrap()
    }

    /// Broadcast pet changes to every player.
    fn broadcast_pet(&mut self, action: u8, pet_type: u8, class: u16, owner: u32, guid: u32) {
        let clients: Vec<usize> = self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER).filter_map(|u| u.client).collect();
        for client in clients {
            self.st.combat.direct.push((client, pet_packet(action, pet_type, class, owner, guid)));
        }
        let frame = self.now();
        self.summon_log(SummonEvent::Pet { frame, action, pet_type, guid, owner });
    }

    pub(crate) fn find_monster(&self, guid: u32) -> Option<UnitId> {
        let freed = &self.st.combat.summon.freed;
        self.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid && !freed.contains(&u.id)).map(|u| u.id)
    }

    /// Disable experience, kill the pet or force its death transition, then broadcast removal.
    fn kill_handler_pet(&mut self, guid: u32) {
        let Some(unit) = self.find_monster(guid) else { return };
        self.st.combat.summon.set_flag(unit, uflag::NOXP, true);
        if self.st.class_rules(unit).class.flag(crate::monster::tables::flag::KILLABLE) {
            self.kill_monster_by(unit, None, false);
        } else {
            let owner = self.st.combat.summon.stored_owner.get(&unit).copied();
            let change = ModeChange { mode: mode::DEATH, target: owner, x: 0, y: 0, path_type: None };
            self.lifecycle_transition(unit, change, true);
        }
        self.broadcast_pet(0, 0, 0, 0, guid);
    }

    /// Move eligible pets immediately when both rooms are available.
    pub(crate) fn relocate_pets(&mut self, owner: UnitId, at: (i32, i32), room: u32) -> usize {
        let mut moved = 0;
        self.manage_pets_for_travel(owner, at, |ctx, pet| {
            ctx.teleport_pet_to_room(pet, at, room);
            moved += 1;
        });
        moved
    }

    /// Only warp pets follow the player. Range pets stay in place within 40 subtiles.
    /// A caller replacing the entire map can defer placement until the new rooms exist.
    pub(crate) fn manage_pets_for_travel(&mut self, owner: UnitId, at: (i32, i32), mut warp: impl FnMut(&mut Self, UnitId)) {
        let Some(lists) = self.st.combat.summon.pets.get(&owner) else { return };
        for index in 1..lists.len() {
            let Some(row) = self.summon_rules().and_then(|r| r.pet_types.get(index)).copied() else { break };
            let pets = &mut self.pet_lists(owner)[index].pets;
            if row.flags & (PETTYPE_WARP | PETTYPE_RANGE) == 0 {
                // Discard the whole list without reducing the summoning limit.
                for guid in std::mem::take(pets) {
                    self.kill_handler_pet(guid);
                }
                continue;
            }
            for guid in pets.clone() {
                let Some(pet) = self.find_monster(guid) else { continue };
                // Eligibility comes from the pet list. The animation mode controls
                // whether the teleport restores the living collision footprint.
                if self.st.combat.summon.merc_dying.contains(&pet) {
                    continue;
                }
                if row.flags & PETTYPE_WARP != 0 {
                    warp(self, pet);
                } else {
                    let (x, y) = self.u(pet).pos;
                    let (dx, dy) = (x - at.0, y - at.1);
                    if dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy)) > 40 * 40 {
                        self.remove_pet_by_guid(owner, guid, true);
                    }
                }
            }
        }
    }

    /// On player death or Classic act travel, remove ordinary pets and lower their limits.
    /// Keep dead hirelings for revival, sending the cost only on the first transition.
    /// Recalculate all limits afterward.
    pub(crate) fn free_all_pets_by_type(&mut self, owner: UnitId) {
        if !self.st.combat.summon.pets.contains_key(&owner) {
            return;
        }
        let count = self.pet_type_count() as usize;
        for index in 1..count.min(self.pet_lists(owner).len()) {
            let guids = self.pet_lists(owner)[index].pets.clone();
            for guid in guids {
                if index == 7 {
                    let Some(pet) = self.find_monster(guid) else { continue };
                    self.broadcast_pet(0, 0, 0, 0, guid);
                    self.alloc_drlg_delete(pet);
                    if self.st.combat.summon.merc_dying.insert(pet) {
                        if self.u(pet).room.is_some() {
                            let change = ModeChange { mode: mode::DEATH, target: Some(owner), x: 0, y: 0, path_type: None };
                            self.lifecycle_transition(pet, change, true);
                        }
                        self.send_revive_cost(owner, pet, guid);
                    }
                    continue;
                }
                self.kill_handler_pet(guid);
                let list = &mut self.pet_lists(owner)[index];
                if let Some(at) = list.pets.iter().position(|&g| g == guid) {
                    list.pets.remove(at);
                }
                list.max -= 1;
            }
        }
        self.recalc_pet_limits(owner);
    }

    /// Remove the matching pet from its list, optionally killing it.
    fn killing_pets(&mut self, owner: UnitId, pet_type: usize, guid: u32, kill: bool) {
        let list = &mut self.pet_lists(owner)[pet_type];
        let Some(at) = list.pets.iter().position(|&g| g == guid) else { return };
        list.pets.remove(at);
        self.broadcast_pet(0, 0, 0, 0, guid);
        if let Some(unit) = self.find_monster(guid) {
            if kill {
                self.kill_handler_pet(guid);
            } else {
                self.st.combat.summon.set_flag(unit, uflag::ISREVIVE, false);
            }
        }
    }

    /// Remove a pet by GUID and notify clients.
    pub(crate) fn remove_pet_by_guid(&mut self, owner: UnitId, guid: u32, kill: bool) {
        if self.u(owner).kind != UNIT_PLAYER {
            return;
        }
        let pet_type = self.st.combat.summon.owners_pet_type(owner, guid);
        if pet_type == 0 && kill {
            self.kill_handler_pet(guid);
        }
        if pet_type as usize >= self.pet_lists(owner).len() {
            return;
        }
        self.killing_pets(owner, pet_type as usize, guid, kill);
        self.broadcast_pet(0, 0, 0, 0, guid);
    }

    /// Remove a killed pet from the owner's list unless it is a hireling. Retain the hireling as
    /// dead and send its revival cost before broadcasting removal.
    pub(super) fn remove_pet_from_unit(&mut self, owner: UnitId, pet: UnitId) {
        if !self.st.combat.summon.pets.contains_key(&owner) {
            return;
        }
        let guid = self.u(pet).guid;
        let pet_type = self.st.combat.summon.owners_pet_type(owner, guid);
        if pet_type != 7 {
            self.remove_pet_by_guid(owner, guid, false);
        }
        let listed = self.pet_lists(owner).get(pet_type as usize).is_some_and(|list| list.pets.contains(&guid));
        if listed {
            self.st.combat.summon.merc_dying.insert(pet);
            self.send_revive_cost(owner, pet, guid);
        }
        self.broadcast_pet(0, 0, 0, 0, guid);
    }

    /// Queue the hireling name and revival cost for its owner.
    fn send_revive_cost(&mut self, owner: UnitId, pet: UnitId, guid: u32) {
        let Some(client) = self.u(owner).client else { return };
        let name_id = self.st.combat.merc.pet_data.get(&(owner, guid)).map_or(0, |data| data.name_id);
        let cost = revive_cost(self.u(pet).stat(stat::LEVEL));
        self.st.combat.direct.push((client, revive_cost_packet(name_id as u16, cost)));
    }

    /// Queue removal in the room's shared delete list for the next unit update.
    pub(in crate::monster::live) fn alloc_drlg_delete(&mut self, unit: UnitId) {
        let (room, guid) = (self.u(unit).room, self.u(unit).guid);
        if let Some(loot) = self.st.loot.as_mut() {
            loot.deleted.push((room, UNIT_MONSTER as u8, guid));
        }
    }

    /// Record the old room before unlinking the monster. Its next update handles visibility
    /// for all nearby clients, so previously revealed clients need no direct removal.
    pub(super) fn free_monster_with_room_delete(&mut self, unit: UnitId) {
        if self.u(unit).room.is_some() {
            self.alloc_drlg_delete(unit);
        }
        let key = self.st.quest_target(unit).unit();
        if let Some(quests) = self.st.quests.as_mut() {
            quests.units.remove(&key);
            quests.attached.remove(&key);
        }
        self.st.teleported.remove(&unit);
        let summon = &mut self.st.combat.summon;
        summon.alignment.remove(&unit);
        summon.flags.remove(&unit);
        summon.umods.remove(&unit);
        summon.life_sent.remove(&unit);
        summon.bound_origin.remove(&unit);
        // In-flight effects also check this set when resolving a retained unit index.
        summon.freed.insert(unit);
        self.free_unit_nodes(unit);
        self.free_server_unit(unit);
    }

    /// Remove conflicting pets in the same group.
    fn remove_conflicting_pets(&mut self, owner: UnitId, pet_type: usize) {
        let rows = self.summon_rules().map(|r| r.pet_types.clone()).unwrap_or_default();
        let Some(group) = rows.get(pet_type).map(|r| r.group) else { return };
        if group <= 0 {
            return;
        }
        for (other, row) in rows.iter().enumerate() {
            if other == pet_type || row.group != group {
                continue;
            }
            // Resolve the first pet repeatedly as the list shrinks.
            while let Some(&guid) = self.pet_lists(owner)[other].pets.first() {
                if self.find_monster(guid).is_none() {
                    break;
                }
                self.remove_pet_by_guid(owner, guid, true);
            }
        }
    }

    /// Set the pet limit and trim excess entries.
    fn set_max_and_trim(&mut self, owner: UnitId, index: usize, max: i32) {
        if index == 1 && max != 1 {
            return;
        }
        if index >= self.pet_lists(owner).len() {
            return;
        }
        self.pet_lists(owner)[index].max = max;
        loop {
            let list = &self.pet_lists(owner)[index];
            let count = list.pets.len() as i32;
            if !(count > max && count > 0 && index != 7) {
                break;
            }
            let guid = list.pets[0];
            self.remove_pet_by_guid(owner, guid, true);
            if self.pet_lists(owner)[index].pets.len() as i32 == count {
                break;
            }
        }
    }

    /// A single-type update looks up each skill by ID, excluding charged item entries.
    /// Learned ranks and equipment grants share the player's entry even during a charged cast.
    pub(crate) fn update_pet_max(&mut self, owner: UnitId, skill_id: i32) {
        if self.u(owner).kind != UNIT_PLAYER {
            return;
        }
        let Some(rules) = self.combat_rules() else { return };
        let Some(row) = rules.skills.get(skill_id as usize) else { return };
        let pet_type = row.pettype as i8 as i32;
        let pet_type_count = self.pet_type_count();
        if pet_type <= 0 || pet_type >= pet_type_count {
            return;
        }
        let pet_skills: Vec<_> = rules
            .skills
            .iter()
            .enumerate()
            .filter(|(_, r)| (r.pettype as i8 as i32) == pet_type)
            .filter(|(id, _)| !self.st.rules.native_d2r || !skill_demons::requires_demon(*id as i32))
            .filter_map(|(id, r)| {
                let level = own_skill_level(self.st, self.u(owner), id as i32)?;
                (level > 0).then_some((id as i32, r.petmax, level))
            })
            .collect();
        let mut max_pets = 0;
        for (sid, petmax_calc, level) in pet_skills {
            let calc = self.skill_calc_value(owner, petmax_calc, sid, level).max(1);
            if calc > max_pets {
                max_pets = calc;
            }
        }
        self.set_max_and_trim(owner, pet_type as usize, max_pets);
    }

    /// Each rise in the running limit trims immediately, so acquisition order matters even
    /// when a later entry raises the same type's limit again.
    pub(crate) fn recalc_pet_limits(&mut self, owner: UnitId) {
        if self.u(owner).kind != UNIT_PLAYER {
            return;
        }
        let count = self.pet_type_count() as usize;
        if count == 0 {
            return;
        }
        let mut best = vec![0; count];
        let charges = super::item_charges::charged_skills(self.st, owner);
        let grants: Vec<_> = crate::item::skill_select::granted_skills(self.st, owner).map(|id| (id, OWN)).collect();
        self.st.combat.sync_pet_skills(owner, grants.into_iter().chain(charges.iter().map(|n| (n.skill, n.owner))));
        let skills = self.st.combat.summon.skill_order.get(&owner).cloned().unwrap_or_default();
        for (skill, source) in skills {
            let level = if source == OWN {
                own_skill_level(self.st, self.u(owner), skill)
            } else {
                charges.iter().find(|n| n.skill == skill && n.owner == source).map(|n| n.effective_level(self.st))
            };
            let Some(level) = level else { continue };
            let row = self.skill_row(skill);
            let t = row.pettype as i8 as i32;
            if t <= 0 || t as usize >= count {
                continue;
            }
            // Demon commands require pets but do not grant any slots.
            if self.st.rules.native_d2r && skill_demons::requires_demon(skill) {
                continue;
            }
            let calc = if level > 0 { self.skill_calc_value(owner, row.petmax, skill, level).max(1) } else { 0 };
            if calc > best[t as usize] {
                best[t as usize] = calc;
                self.set_max_and_trim(owner, t as usize, calc);
            }
        }
        let rows = self.summon_rules().map(|r| r.pet_types.clone()).unwrap_or_default();
        for (i, row) in rows.iter().enumerate() {
            if best[i] <= 0 {
                self.set_max_and_trim(owner, i, i32::from(row.basemax));
            }
        }
    }

    /// Recalculate a zero limit and replace the oldest pet when at capacity.
    pub(crate) fn kill_pet_on_recast(&mut self, owner: UnitId, pet: Option<UnitId>, pet_type: usize) -> bool {
        if self.pet_lists(owner)[pet_type].max == 0 {
            self.recalc_pet_limits(owner);
            if self.pet_lists(owner)[pet_type].max == 0 {
                let guid = pet.map_or(u32::MAX, |p| self.u(p).guid);
                self.kill_handler_pet(guid);
                return false;
            }
        }
        let list = &self.pet_lists(owner)[pet_type];
        if list.pets.len() as i32 == list.max
            && let Some(&first) = list.pets.first()
        {
            self.killing_pets(owner, pet_type, first, true);
        }
        let guid = pet.map_or(u32::MAX, |p| self.u(p).guid);
        self.pet_lists(owner)[pet_type].pets.push(guid);
        true
    }

    /// Register a replacement pet under its owner's limit.
    pub(super) fn resummon_pet(&mut self, owner: UnitId, pet: Option<UnitId>, pet_type: i32, calc: i32) {
        if self.u(owner).kind != UNIT_PLAYER || pet_type <= 0 || pet_type >= self.pet_type_count() {
            return;
        }
        let t = pet_type as usize;
        self.remove_conflicting_pets(owner, t);
        self.set_max_and_trim(owner, t, calc);
        if !self.kill_pet_on_recast(owner, pet, t) {
            return;
        }
        let (guid, class) = pet.map_or((u32::MAX, 0xFFFF), |p| (self.u(p).guid, self.u(p).class_id as u16));
        let owner_guid = self.u(owner).guid;
        self.broadcast_pet(1, pet_type as u8, class, owner_guid, guid);
    }

    /// Kill the previous Necromancer pet without granting experience.
    fn clear_necro_pet(&mut self, owner: UnitId) {
        let Some(guid) = self.st.combat.summon.necro_pet.remove(&owner) else { return };
        if let Some(unit) = self.find_monster(guid) {
            self.st.combat.summon.set_flag(unit, uflag::NOXP, true);
            self.kill_monster_by(unit, Some(owner), true);
        }
    }

    /// Assign the minion's AI owner and boss transfer flags.
    pub(super) fn assign_minion_owner(&mut self, unit: UnitId, owner: Option<UnitId>, param: bool, transfer_boss: bool) {
        let (guid, kind) = owner.map_or((NO_OWNER, 6), |o| (self.u(o).guid, self.u(o).kind));
        self.assign_minion_owner_by_guid(unit, guid, kind, param, transfer_boss);
    }

    /// AI callbacks supply the owner's identity directly, even when it cannot be resolved.
    pub(super) fn assign_minion_owner_by_guid(&mut self, unit: UnitId, guid: u32, kind: u32, param: bool, transfer_boss: bool) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        if let Some(ai) = self.um(unit).ai.as_mut() {
            // Set ownership and transfer flags independently.
            if transfer_boss {
                ai.ai.set(2);
            }
            if param {
                ai.ai.set(1);
            }
            ai.ai.owner_ex_guid = guid;
            ai.ai.owner_ex_type = kind;
        }
    }

    /// Store the AI owner's GUID and type.
    pub(super) fn set_owner_guid_and_type(&mut self, unit: UnitId, owner: UnitId) {
        let (guid, kind) = (self.u(owner).guid, self.u(owner).kind);
        if let Some(ai) = self.um(unit).ai.as_mut() {
            ai.ai.owner_guid = guid;
            ai.ai.owner_type = kind;
        }
    }

    /// Mirror ownership in a source state and stat list. Player type zero needs only the ID
    /// because zero stats are omitted. Clearing ownership removes the state and detaches the
    /// list.
    pub(crate) fn store_owner(&mut self, unit: UnitId, owner: Option<UnitId>) {
        let Some(owner) = owner else {
            self.st.combat.summon.stored_owner.remove(&unit);
            self.set_state(unit, STATE_SOURCE_UNIT, false);
            let states = &mut self.um(unit).states;
            if let Some(index) = states.by_state(STATE_SOURCE_UNIT) {
                states.lists.remove(index);
            }
            return;
        };
        let (owner_kind, owner_guid) = (self.u(owner).kind, self.u(owner).guid);
        self.st.combat.summon.stored_owner.insert(unit, owner);
        self.set_state(unit, STATE_SOURCE_UNIT, true);
        let u = self.um(unit);
        let index = match u.states.by_state(STATE_SOURCE_UNIT) {
            Some(index) => index,
            None => {
                let mut list = StatList::new(0, 0, u.kind, u.guid);
                list.state = STATE_SOURCE_UNIT;
                u.states.attach(list);
                u.states.lists.len() - 1
            }
        };
        let list = &mut u.states.lists[index];
        list.set_stat(STAT_SOURCE_UNIT_TYPE, owner_kind as i32, 0);
        list.set_stat(STAT_SOURCE_UNIT_ID, owner_guid as i32, 0);
    }

    /// Select the monster's AI function.
    pub(super) fn attach_ai(&mut self, unit: UnitId, function_id: i32) {
        crate::monster::live::ai_view::attach_ai(self, unit, function_id);
    }

    /// Optionally mark the monster unique, append one of up to nine modifiers and run its
    /// initializer. Summon modifiers 15, 21, 32 and 42 have no initializer.
    pub(crate) fn init_umods(&mut self, unit: UnitId, umod: u8, init_type: bool) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        if init_type {
            // The area tracks unique status without regional counts.
            self.set_monster_data_flags(unit, montype::UNIQUE, true);
        }
        let list = self.st.combat.summon.umods.entry(unit).or_default();
        if list.len() >= 9 {
            return;
        }
        list.push(umod);
        let init = super::umod::UmodInit { umod, apply: init_type, ..Default::default() };
        self.umod_init(unit, init, false);
    }

    /// Initialize the modifier on each minion of the monster's AI owner, newest first, without
    /// applying the leader bonus.
    pub(crate) fn dispatch_init_to_minions(&mut self, unit: UnitId, umod: u8) {
        if !super::umod::has_init(umod) || self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        let Some(owner) = self.ai_owner(unit).filter(|&o| self.u(o).kind == UNIT_MONSTER) else { return };
        let minions = self.st.combat.summon.minions.get(&owner).cloned().unwrap_or_default();
        for guid in minions {
            if let Some(minion) = self.find_monster(guid) {
                self.umod_init(minion, super::umod::UmodInit { umod, apply: false, ..Default::default() }, false);
            }
        }
    }

    /// Test whether any requested monster type bit is set.
    pub(crate) fn check_monster_type(&self, unit: UnitId, mask: u16) -> bool {
        self.u(unit).kind == UNIT_MONSTER && self.st.combat.summon.mon_type.get(&unit).is_some_and(|t| t & mask != 0)
    }

    /// Toggle monster type bits.
    pub(crate) fn set_monster_data_flags(&mut self, unit: UnitId, mask: u16, on: bool) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        let t = self.st.combat.summon.mon_type.entry(unit).or_insert(0);
        if on {
            *t |= mask;
        } else {
            *t &= !mask;
        }
    }

    /// Check active states for the `udead` flag.
    pub(crate) fn has_udead_state(&self, unit: UnitId) -> bool {
        let rules = &self.st.rules.states;
        let u = self.u(unit);
        (0..rules.flags.len() as u32).any(|s| u.state(s) && rules.flag(s, STATES_FLAG_UDEAD))
    }

    // Monster minion lists.

    /// Prepend the minion GUID to its monster owner's list.
    pub(super) fn add_minion_to_list(&mut self, unit: UnitId, minion: Option<UnitId>) {
        if self.u(unit).kind != UNIT_MONSTER || self.u(unit).ai.is_none() {
            return;
        }
        let guid = minion.map_or(u32::MAX, |m| self.u(m).guid);
        self.st.combat.summon.minions.entry(unit).or_default().insert(0, guid);
        let frame = self.now();
        self.summon_log(SummonEvent::Minion { frame, owner: unit, guid, added: true });
    }

    /// Look up a monster by GUID.
    fn find_live_monster(&self, guid: u32) -> Option<UnitId> {
        self.find_monster(guid)
    }

    /// Clear the minion's AI owner.
    pub(super) fn clear_minion_owner(&mut self, minion: UnitId) {
        if let Some(ai) = self.um(minion).ai.as_mut() {
            ai.ai.owner_ex_guid = NO_OWNER;
            ai.ai.owner_ex_type = UNIT_MONSTER;
        }
    }

    /// Detach the unit from its monster owner and clear the link when the owner resolves.
    pub(super) fn free_ai_of_minions(&mut self, unit: UnitId) {
        let Some(owner) = self.ai_owner(unit).filter(|&o| self.u(o).kind == UNIT_MONSTER) else { return };
        let guid = self.u(unit).guid;
        let Some(at) = self.st.combat.summon.minions.get(&owner).and_then(|l| l.iter().position(|&g| g == guid)) else { return };
        if let Some(minion) = self.find_live_monster(guid) {
            self.clear_minion_owner(minion);
        }
        self.st.combat.summon.minions.get_mut(&owner).unwrap().remove(at);
        let frame = self.now();
        self.summon_log(SummonEvent::Minion { frame, owner, guid, added: false });
    }

    /// A self-owned leader releases its entire minion list.
    fn free_ai_of_minions_less_safe(&mut self, unit: UnitId) {
        if self.ai_owner(unit) != Some(unit) || self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        let list = self.st.combat.summon.minions.remove(&unit).unwrap_or_default();
        let frame = self.now();
        for guid in list {
            if let Some(minion) = self.find_live_monster(guid) {
                self.clear_minion_owner(minion);
            }
            self.summon_log(SummonEvent::Minion { frame, owner: unit, guid, added: false });
        }
    }

    /// Death changes ownership without consuming the old list. Only members still in
    /// the unit table participate, including corpses. Inactive records keep their links.
    pub(in crate::monster::live) fn update_pack_on_death(&mut self, unit: UnitId) {
        let Some(ai) = self.u(unit).ai.as_ref().filter(|ai| ai.ai.has(1)) else { return };
        let Some(members) = self.st.combat.summon.minions.get(&unit).cloned() else { return };
        if !ai.ai.has(2) {
            for guid in members {
                if let Some(member) = self.find_monster(guid) {
                    self.clear_minion_owner(member);
                }
            }
            return;
        }

        // Promote the first resolved member. Prepend the former leader first,
        // then the remaining members in the old list's traversal order.
        let Some(leader) = members.iter().find_map(|&guid| self.find_monster(guid)) else { return };
        self.assign_minion_owner(leader, Some(leader), true, true);
        self.assign_minion_owner(unit, Some(leader), false, false);
        self.add_minion_to_list(leader, Some(unit));
        for guid in members {
            if let Some(member) = self.find_monster(guid).filter(|&id| id != leader) {
                self.assign_minion_owner(member, Some(leader), false, false);
                self.add_minion_to_list(leader, Some(member));
            }
        }
    }

    /// Revival and conversion release a leader's pack or detach an individual minion.
    pub(crate) fn free_monster_minions(&mut self, unit: UnitId) {
        let Some(owner) = self.ai_owner(unit).filter(|&o| self.u(o).kind == UNIT_MONSTER) else { return };
        if owner == unit {
            self.free_ai_of_minions_less_safe(unit);
        } else {
            self.free_ai_of_minions(unit);
        }
    }

    /// Dispatch timer 7 to each active unique modifier.
    pub(crate) fn umod_event(&mut self, unit: UnitId) {
        self.umod_dispatch(unit, super::umod::UmodPhase::Event);
    }

    /// Skip dead minions and retry protected ones in three frames. Remove a player's pet through
    /// its owner or enter death mode directly.
    pub(crate) fn handle_minion_death(&mut self, unit: UnitId) {
        if self.u(unit).dead() || self.st.combat.summon.freed.contains(&unit) {
            return;
        }
        if self.u(unit).state(STATE_UNINTERRUPTABLE) {
            let frame = self.now() + 3;
            self.set_event_kind(unit, EVENT_UMOD, frame, 0, 0);
            return;
        }
        let owner = self.ai_owner(unit);
        if let Some(owner) = owner.filter(|&o| self.u(o).kind == UNIT_PLAYER) {
            let guid = self.u(unit).guid;
            self.remove_pet_by_guid(owner, guid, true);
            return;
        }
        let change = ModeChange { mode: mode::DEATH, target: None, x: 0, y: 0, path_type: None };
        self.lifecycle_transition(unit, change, true);
    }

    /// Resolve the owner recorded by the AI.
    pub(crate) fn ai_owner(&self, unit: UnitId) -> Option<UnitId> {
        self.st.ai_owner(unit)
    }

    pub(super) fn next_monster_guid(&self) -> u32 {
        if let Some(guids) = &self.st.combat.unit_guids {
            return guids.next(crate::seed::streams::UnitType::Monster);
        }
        self.st.units.iter().filter(|u| u.kind == UNIT_MONSTER).map(|u| u.guid).max().map_or(1, |g| g.wrapping_add(1))
    }

    /// Place a summon and register it with its owner.
    pub(crate) fn create_summon(&mut self, cast: PetCast) -> Option<UnitId> {
        let owner = cast.owner;
        let (tx, ty) = if cast.flags & 1 != 0 { cast.at } else { self.target_or_cursor(owner) };
        let owner_room = self.u(owner).room?;
        let room = crate::monster::live::ai_view::better_room(self, owner, owner_room, tx, ty)?;
        if !self.ensure_class(cast.class) {
            self.unported(owner, "summon class outside the installed monster tables");
            return None;
        }
        let at = if self.st.ai.rooms.contains_key(&room) {
            let first = crate::monster::live::ai_view::place_monster(self, owner, room, (tx, ty), cast.class, -1, 0x42);
            match first {
                Some(at) => Some(at),
                None if cast.flags & 4 != 0 => None,
                None => crate::monster::live::ai_view::place_monster(self, owner, room, (tx, ty), cast.class, 4, 0x42),
            }
        } else {
            // Treat an area without level rooms as one open room and use the requested point.
            (tx != 0 && ty != 0).then_some((tx, ty))
        }?;
        // Placement consumes the room seed. The new unit draws its own seed from the game stream.
        let seed = self.st.combat.game_seed.fork();
        let spec = SpawnSpec { guid: self.next_monster_guid(), x: at.0, y: at.1, seed: seed.words(), room, class: Some(cast.class), creation_level: None };
        let monster = push_live_monster(self.st, &spec, 0x42);
        let unit = self.finish_monster_init(monster);
        attach_monster_path(self.st, unit as usize);
        self.st.combat.summon.summoned.insert(unit);
        if cast.mode != mode::NEUTRAL {
            let change = ModeChange { mode: cast.mode, target: None, x: at.0, y: at.1, path_type: None };
            self.lifecycle_transition(unit, change, true);
        } else {
            self.set_neutral_spawn_target(unit);
        }
        let frame = self.now();
        let guid = spec.guid;
        self.summon_log(SummonEvent::Spawn { frame, owner, unit, class: cast.class, guid, at });
        // Initialize the pet after placement.
        if cast.flags & 8 == 0 {
            self.st.combat.summon.set_flag(unit, uflag::ISREVIVE, true);
        }
        if cast.flags & 2 != 0 {
            self.clear_necro_pet(owner);
            self.st.combat.summon.necro_pet.insert(owner, guid);
        }
        self.resummon_pet(owner, Some(unit), cast.pet_type, cast.skill_calc.max(1));
        self.st.combat.summon.set_flag(unit, uflag::NOTC, true);
        self.assign_minion_owner(unit, Some(owner), false, false);
        self.attach_ai(unit, cast.function_id);
        self.reschedule_think(unit);
        self.remove_kind(unit, EVENT_AI_THINK);
        let frame = self.now() + 0x19;
        self.set_event_kind(unit, EVENT_AI_THINK, frame, 0, 0);
        Some(unit)
    }

    /// Resolve the base class for a populated level before spawning at the unit. Keep the
    /// requested class if the level has no override.
    pub(crate) fn spawn_monster_base(&mut self, unit: UnitId, class: i32, anim_mode: u32, radius: i32, flags: u16) -> Option<UnitId> {
        let level = self.unit_populated_level_id(unit);
        if level == 0 {
            return None;
        }
        let base = self.st.ai.level_bases.get(&(level, class)).copied().unwrap_or(class);
        self.spawn_monster_at_unit(unit, base, anim_mode, radius, flags)
    }

    /// Spawn at the unit's position in its current room.
    pub(crate) fn spawn_monster_at_unit(&mut self, unit: UnitId, class: i32, anim_mode: u32, radius: i32, flags: u16) -> Option<UnitId> {
        let room = self.u(unit).room?;
        let at = self.u(unit).pos;
        self.spawn_monster_at_room_pos(unit, room, at, class, anim_mode, radius, flags)
    }

    /// Spawn in the given room at the supplied position. Attribute events to the caller.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_monster_at_room_pos(
        &mut self,
        unit: UnitId,
        room: u32,
        at: (i32, i32),
        class: i32,
        anim_mode: u32,
        radius: i32,
        flags: u16,
    ) -> Option<UnitId> {
        if !self.ensure_class(class) {
            self.unported(unit, "SpawnMonsterAtUnit class outside the installed monster tables");
            return None;
        }
        let at = if self.st.ai.rooms.contains_key(&room) {
            crate::monster::live::ai_view::place_monster(self, unit, room, at, class, radius, flags)?
        } else {
            // Assume one open room when no level rooms are available.
            at
        };
        // Use the room seed for placement and the game stream for the new unit's seed.
        let seed = self.st.combat.game_seed.fork();
        let spec = SpawnSpec { guid: self.next_monster_guid(), x: at.0, y: at.1, seed: seed.words(), room, class: Some(class), creation_level: None };
        let monster = push_live_monster(self.st, &spec, flags);
        let created = self.finish_monster_init(monster);
        attach_monster_path(self.st, created as usize);
        if anim_mode != mode::NEUTRAL {
            let change = ModeChange { mode: anim_mode, target: None, x: at.0, y: at.1, path_type: None };
            self.lifecycle_transition(created, change, true);
        } else {
            // Enter the initial mode even for neutral monsters so the first decision is
            // scheduled.
            self.set_velocity_and_transition(created, at.0, at.1);
        }
        // Monsters in rooms with clients think two frames after placement.
        if self.st.occupied_rooms.contains(&room) {
            self.reschedule_think(created);
        }
        Some(created)
    }

    /// Send removal to clients that saw the monster and release collision and timers. Retain the
    /// unit slot.
    pub(crate) fn free_unit(&mut self, unit: UnitId) {
        if !self.st.combat.summon.freed.insert(unit) {
            return;
        }
        let guid = self.u(unit).guid;
        let kind = self.u(unit).kind as u8;
        for client in std::mem::take(&mut self.um(unit).revealed) {
            let mut packet = vec![0x0A, kind];
            packet.extend_from_slice(&guid.to_le_bytes());
            self.st.combat.direct.push((client, packet));
        }
        if let Some(path) = self.um(unit).path.dynamic.take() {
            path.remove_unit_collision(&mut self.st.map);
        }
        for kind in [EVENT_MODE_CHANGE, EVENT_END_ANIM, EVENT_AI_THINK, 3, super::skill_druid::EVENT_ACTIVE_STATE, 6, EVENT_UMOD, 8, super::aura::EVENT_PERIODIC_STATS, 10, 12] {
            self.remove_kind(unit, kind);
        }
        self.st.ai.forget_unit(unit);
        self.st.combat.summon.minions.remove(&unit);
        for list in self.st.combat.summon.player_nodes.values_mut() {
            list.retain(|&u| u != unit);
        }
        let u = self.um(unit);
        u.room = None;
        u.mode = mode::DEAD;
        u.target = None;
        let frame = self.now();
        self.summon_log(SummonEvent::Freed { frame, unit });
    }

    // ---- summon stat packages ----

    /// Apply the owner's passive summon resistances.
    pub(super) fn apply_summon_resist_passive(&mut self, owner: UnitId, summon: UnitId) {
        let value = self.u(owner).stat(STAT_PASSIVE_SUMMON_RESIST);
        if value == 0 {
            return;
        }
        let (kind, guid) = (self.u(summon).kind, self.u(summon).guid);
        let mut list = StatList::new(0, 0, kind, guid);
        for (absorb, resist) in [(STAT_ABSORBFIRE_PERCENT, STAT_FIRERESIST), (STAT_ABSORBLIGHT_PERCENT, STAT_LIGHTRESIST), (STAT_ABSORBCOLD_PERCENT, STAT_COLDRESIST)] {
            if self.u(summon).stat(absorb) <= 0 {
                list.set_stat(resist, value, 0);
            }
        }
        list.set_stat(STAT_POISONRESIST, value, 0);
        self.um(summon).states.attach(list);
    }

    /// Set skeleton appearance from mastery level.
    fn set_skeleton_components(&mut self, shield: bool, roll: bool, seed_unit: UnitId, skeleton: UnitId, level: i32) {
        let row = SKELETON_COMPONENTS[level.clamp(0, 10) as usize];
        let c = &mut self.um(skeleton).components;
        c[0] = row[0];
        c[1] = row[2];
        c[8] = row[3];
        c[9] = row[4];
        c[2] = row[5];
        c[3] = row[6];
        c[4] = row[7];
        if shield {
            c[7] = row[1];
        }
        if roll {
            let value = (self.um(seed_unit).seed.draw() & 3) as u8;
            let c = &mut self.um(skeleton).components;
            c[0xB] = value;
            c[0xC] = value;
            // Initialize the first two AI arguments to 1 and 0, preserving the third.
            if let Some(ai) = self.um(skeleton).ai.as_mut() {
                ai.ai.arg0 = 1;
                ai.ai.arg1 = 0;
            }
        } else {
            self.um(skeleton).components[5] = row[8];
        }
    }

    /// State 97 is Skeleton Mastery only when a passive without handlers or stats grants it.
    pub(super) fn grants_skeleton_mastery(&self) -> bool {
        self.combat_rules().map(|r| &r.skills).filter(|s| !s.is_empty()).is_none_or(|skills| {
            skills.iter().any(|row| {
                row.passivestate == STATE_SKEL_MASTERY as i32 && row.srvstfunc == 0 && row.srvdofunc == 0 && row.passivestat[0] < 0
            })
        })
    }

    /// The `skel_mastery` state list's `modifierlist_level` (1 without the state).
    fn skeleton_mastery_level(&self, unit: UnitId) -> i32 {
        if !self.u(unit).state(STATE_SKEL_MASTERY) || !self.grants_skeleton_mastery() {
            return 1;
        }
        self.u(unit).states.by_state(STATE_SKEL_MASTERY).map_or(1, |i| self.u(unit).states.lists[i].base(skill_sor::STAT_MODIFIER_LEVEL))
    }

    /// Above level two, roll a skeleton's shield on the caster seed. Skeletal mages roll
    /// components 11 and 12.
    pub(super) fn dispatch_summon_mastery(&mut self, owner: UnitId, summon: UnitId, skill_id: i32, level: i32) {
        let mastery = self.skeleton_mastery_level(owner);
        match self.u(summon).class_id {
            0x16B => {
                let mut shield = false;
                if level > 2 {
                    let chance = self.skill_row(skill_id).param[0];
                    let roll = self.um(owner).seed.draw();
                    shield = ((roll % 100) as i32) < chance;
                }
                self.set_skeleton_components(shield, false, owner, summon, mastery);
            }
            0x16C => self.set_skeleton_components(false, true, owner, summon, mastery),
            _ => {}
        }
    }

    /// With no explicit level, use three quarters of the owner's level plus the offset, clamped
    /// to 1 through owner level. Add level-based defense and accuracy.
    pub(super) fn set_summon_base_stats(&mut self, owner: UnitId, pet: UnitId, mut level: i32, offset: i32) -> bool {
        if level <= 0 {
            let owner_level = self.u(owner).stat(stat::LEVEL);
            level = (owner_level * 3 / 4 + offset).max(1).min(owner_level);
        }
        if level != 0 {
            self.um(pet).set(stat::LEVEL, level);
        }
        let monlvl = &self.st.rules.monlvl;
        let max = monlvl.len() as i32 - 1;
        if level >= max {
            level = max;
        }
        let Some(row) = usize::try_from(level).ok().and_then(|l| monlvl.get(l)).copied() else { return false };
        let difficulty = usize::from(self.st.rules.difficulty.min(2));
        // Single-player scaling uses the first three difficulty columns.
        let column = usize::from(self.st.rules.multiplayer) * 3 + difficulty;
        let u = self.um(pet);
        let ac = u.base_stats().get(&stat::ARMORCLASS).copied().unwrap_or(0);
        let th = u.base_stats().get(&stat::TOHIT).copied().unwrap_or(0);
        u.set(stat::ARMORCLASS, ac.wrapping_add(row.ac[column]));
        u.set(stat::TOHIT, th.wrapping_add(row.th[column]));
        true
    }

    /// Register stat item events on queue 2 under the owner's GUID.
    pub(super) fn stat_item_events(&mut self, summon: UnitId, stat_id: i32) {
        let Some(events) = self.summon_rules().and_then(|r| r.stat_events.get(stat_id as usize)).copied() else { return };
        if events[0] <= 0 {
            return;
        }
        let guid = self.u(summon).guid as i32;
        let exists = self.st.combat.sorc.unit_events.get(&summon).is_some_and(|l| l.iter().any(|e| e.queue == 2 && e.owner == guid && e.skill == stat_id << 16));
        if exists {
            return;
        }
        for (kind, func) in [(events[0], events[2]), (events[1], events[3])] {
            if kind <= 0 {
                continue;
            }
            let event = UnitEvent { kind: kind as u8, skill: stat_id << 16, level: 0, func: i32::from(func), queue: 2, owner: guid };
            self.st.combat.sorc.add_event(summon, event);
        }
    }

    /// Passive bonuses change base stats. Aura bonuses stay on their attached list.
    /// Either can change the full maximum before the percentage life bonus is applied.
    fn add_summon_bonus(&mut self, summon: UnitId, id: u32, value: i32, list: Option<usize>) {
        if let Some(index) = list {
            let list = &mut self.um(summon).states.lists[index];
            list.set_stat(id, list.base(id).wrapping_add(value), 0);
            self.reconcile_state_vitals(summon);
        } else {
            let u = self.um(summon);
            let old_max = (id == stat::MAXHP).then(|| u.stat(stat::MAXHP));
            let base = u.base_stats().get(&id).copied().unwrap_or(0);
            u.set(id, base.wrapping_add(value));
            if let Some(old_max) = old_max {
                self.monster_max_life_changed(summon, old_max);
            }
        }
        self.stat_item_events(summon, id as i32);
    }

    /// Copy only the owner's bonuses selected by the summon skill at cast time.
    pub(super) fn apply_summon_passives(&mut self, owner: UnitId, summon: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        let stat_count = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        let extra = self.summon_rules().filter(|_| self.st.rules.native_d2r)
            .and_then(|r| r.native_passives.get(skill_id as usize)).copied();
        // D2R rules take only selected bonuses from the slots past the main record.
        let direct = if self.st.rules.native_d2r { MAIN_PASSIVE_SLOTS } else { PASSIVE_SLOTS };
        let demon = matches!(skill_id, skill_demons::GOATMAN | skill_demons::TAINTED | skill_demons::DEFILER | skill_bind::BIND);
        let bonuses = extra.into_iter().flatten().filter(|&(id, _)| {
            // Demons take physical resistance, added damage and crushing blow.
            demon && matches!(id, 36 | 111 | 136)
                // Native summons specify individual sunder, mastery and pierce formulas.
                || matches!(id, 187 | 189..=193 | 329..=336)
                    && !(skill_id == skill_bind::BIND && row.passivestat[..direct].contains(&id))
        });
        for (id, calc) in row.passivestat.into_iter().zip(row.passivecalc).take(direct).chain(bonuses) {
            if id < 0 || id >= stat_count {
                continue;
            }
            let value = self.skill_calc_value(owner, calc, skill_id, level);
            self.add_summon_bonus(summon, id as u32, value, None);
        }
    }

    /// Apply skill and item-level bonuses to the summon.
    pub(super) fn apply_summon_buffs(&mut self, owner: UnitId, summon: UnitId, skill_id: i32, level: i32, item_level: i32) -> bool {
        if skill_id == 0 {
            return false;
        }
        let row = self.skill_row(skill_id);
        self.apply_summon_passives(owner, summon, skill_id, level, &row);
        let stat_count = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        let mut list_index: Option<usize> = None;
        for k in 0..6 {
            let id = row.aurastat[k];
            if id < 0 || id >= stat_count {
                continue;
            }
            let value = self.skill_calc_value(owner, row.aurastatcalc[k], skill_id, level);
            if value == 0 {
                continue;
            }
            if list_index.is_none() {
                let u = self.um(summon);
                u.states.attach(StatList::new(0, 0, u.kind, u.guid));
                list_index = Some(u.states.lists.len() - 1);
            }
            self.add_summon_bonus(summon, id as u32, value, list_index);
        }
        if row.aurastate > 0 && self.st.class_rules(summon).states.valid(row.aurastate as u32) {
            self.set_state(summon, row.aurastate as u32, true);
            if let Some(i) = list_index {
                self.um(summon).states.lists[i].state = row.aurastate as u32;
            }
        }
        let pct = self.skill_calc_value(owner, row.calc[0], skill_id, level);
        let old_max = self.u(summon).stat(stat::MAXHP);
        let max_hp = old_max.wrapping_add(apply_percent_inline(old_max, pct, 100));
        self.um(summon).set(stat::MAXHP, max_hp);
        self.monster_max_life_changed(summon, old_max);
        self.um(summon).set(stat::HITPOINTS, max_hp);
        // Grant the calculated summon skill and select auras on the right hand.
        self.summon_skills(owner, summon, skill_id, level, &row);
        if row.auraevent[0] >= 0 {
            self.st.combat.sorc.remove_events(summon, 1, row.aurastate);
            for k in 0..3 {
                if row.auraevent[k] < 0 {
                    break;
                }
                let event = UnitEvent { kind: row.auraevent[k] as u8, skill: skill_id, level, func: row.auraeventfunc[k], queue: 1, owner: row.aurastate };
                self.st.combat.sorc.add_event(summon, event);
            }
        }
        if row.sumumod > 0 && row.sumumod < 0x2B {
            self.init_umods(summon, row.sumumod as u8, true);
        }
        let overlays = self.summon_rules().map_or(0, |r| r.overlay_count);
        if row.sumoverlay > 0 && row.sumoverlay < overlays {
            self.st.combat.summon.overlays.insert(summon, row.sumoverlay);
            self.set_unit_overlay(summon, row.sumoverlay as i32);
        }
        let item_level = if item_level != 0 {
            item_level
        } else {
            let owner_level = self.u(owner).stat(stat::LEVEL);
            (level * 3).max(1).min(owner_level)
        };
        self.equip_summon_items(Some(owner), summon, level, item_level, false);
        true
    }

    /// For each eligible equipment row, roll one valid slot using the summon's seed. Equip only
    /// empty slots on monsters with inventory. A blank code copies the owner's item code at that
    /// location.
    pub(crate) fn equip_summon_items(&mut self, owner: Option<UnitId>, unit: UnitId, level: i32, item_level: i32, on_init: bool) {
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        let class = &self.st.class_rules(unit).class;
        if !class.flag(MONFLAG_INVENTORY) {
            return;
        }
        let rows = class.equipment.clone().or_else(|| self.summon_rules()?.classes.as_ref()?.equipment.for_class(class.id));
        let Some(rows) = rows else { return };
        for row in EquipRow::eligible(&rows, level, on_init) {
            let Some(mut request) = row.select(&mut self.um(unit).seed, item_level) else { continue };
            if self.monster_item_at(unit, request.loc) {
                continue;
            }
            if request.code == BLANK {
                let Some(code) = owner.and_then(|owner| self.owner_item_code(owner, request.loc)) else { continue };
                request.code = code;
            }
            self.create_and_equip_item(unit, request);
        }
    }

    /// Replay only the slot rolls. Both game seeds and the item ID were
    /// allocated before the first follower could be placed.
    pub(crate) fn equip_population_items(&mut self, unit: UnitId, equipment: InitEquipment) {
        for _ in 0..equipment.draws {
            self.um(unit).seed.draw();
        }
        if let Some(item) = equipment.item {
            self.equip_template(unit, item.request, Some(item));
        }
    }

    /// Read the owner's equipped item code at the specified body location.
    fn owner_item_code(&self, owner: UnitId, loc: u8) -> Option<u32> {
        if let Some(inventory) = self.carried_inventory(owner) {
            return inventory.items.iter().find(|i| i.mode == item_mode::EQUIPMENT && i.body_loc == loc).map(|i| i.code);
        }
        let arms = self.st.combat.arms.get(&owner)?;
        let item = match loc {
            4 => arms.weapon.as_ref(),
            5 => arms.other.as_ref(),
            9 => arms.boots.as_ref(),
            _ => None,
        }?;
        self.summon_rules()?.classes.as_ref()?.equipment.codes.get(usize::try_from(item.profile.class).ok()?).copied()
    }

    /// The player's carried items (`Loot::inventories`, matched on the client).
    fn carried_inventory(&self, unit: UnitId) -> Option<&crate::item::pickup::Inventory> {
        let u = self.u(unit);
        if u.kind != UNIT_PLAYER {
            return None;
        }
        let client = u.client?;
        self.st.loot.as_ref()?.inventories.iter().find(|i| i.client == client)
    }

    /// Whether the monster already has an item at this location.
    fn monster_item_at(&self, unit: UnitId, loc: u8) -> bool {
        let summon = &self.st.combat.summon;
        summon.equipment.get(&unit).is_some_and(|l| l.iter().any(|i| i.mode == item_mode::EQUIPMENT && i.body_loc == loc))
            || (self.st.loot.is_none() && summon.items.get(&unit).is_some_and(|l| l.iter().any(|i| i.loc == loc)))
    }

    /// Create an identified item on the shared item stream. Failed equipment frees the item but
    /// consumes the GUID. Successful equipment restores full durability. Visible summon equipment
    /// is sent on reveal. Without item tables, record the request alone.
    pub(super) fn create_and_equip_item(&mut self, unit: UnitId, request: SummonItem) {
        self.equip_template(unit, request, None);
    }

    fn equip_template(&mut self, unit: UnitId, request: SummonItem, reserved: Option<ReservedItem>) {
        let Some(data) = self.st.loot.as_ref().map(|l| Arc::clone(&l.data)) else {
            let known = reserved.is_some() || self.summon_rules().and_then(|r| r.classes.as_ref())
                .is_some_and(|tables| tables.equipment.codes.contains(&request.code));
            if !known {
                return;
            }
            self.st.combat.summon.items.entry(unit).or_default().push(request);
            let frame = self.now();
            self.summon_log(SummonEvent::Equip { frame, unit, item: request, guid: None });
            self.unported(unit, "MonsterCreateAndEquipItem without the item tables");
            return;
        };
        let tables = &data.tables;
        let Some(class_id) = tables.class_from_code(request.code) else { return };
        let expansion = self.st.rules.expansion;
        let ctx = GenContext {
            class_id,
            quality: request.quality,
            file_index: 0,
            flags: item_flag::IGNORE | ITEMFLAG_BOUGHT,
            item_level: request.item_level.max(1),
            pos: (0, 0),
            item_format: if expansion { 0x65 } else { 2 },
            expansion,
            difficulty: self.st.rules.difficulty,
            closed_non_ladder: self.st.closed_non_ladder(),
            source_class: Some(self.u(unit).class_id),
            source_is_player: false,
        };
        let Some(loot) = self.st.loot.as_mut() else { return };
        let generated = match reserved {
            Some(item) => create_item_instance(tables, &mut ReservedUnits(Some(item), &mut loot.unique_spawn), &ctx),
            None => create_item_instance(tables, &mut LootItemUnits(loot), &ctx),
        };
        let Some(mut item) = generated else { return };
        item.flags |= item_flag::IDENTIFIED | ITEMFLAG_MONSTER;
        item.mode = item_mode::CURSOR;
        item.body_loc = request.loc;
        self.st.combat.summon.items.entry(unit).or_default().push(request);
        if request.loc == 0 {
            return;
        }
        let guid = item.guid;
        let equipped = self.equip_item_to_body_loc(unit, item, request.loc, &data);
        let frame = self.now();
        if equipped {
            let armed = self.st.combat.summon.equipment.get_mut(&unit).and_then(|l| l.iter_mut().find(|i| i.guid == guid)).map(|item| {
                let max = item.stat(item_stat::MAXDURABILITY);
                item.set(item_stat::DURABILITY, max);
                item.clone()
            });
            if let (Some(item), Some(loot)) = (armed, self.st.loot.as_mut()) {
                loot.refresh_item_replenish(&item, frame);
            }
        }
        self.summon_log(SummonEvent::Equip { frame, unit, item: request, guid: equipped.then_some(guid) });
    }

    /// Equip a mode-4 item without checking requirements if the slot accepts it. Attach stats
    /// outside swap slots and discard the item on failure.
    pub(crate) fn equip_item_to_body_loc(&mut self, unit: UnitId, mut item: crate::item::generate::Item, loc: u8, data: &crate::item::ground::LootData) -> bool {
        if item.mode != item_mode::CURSOR {
            return false;
        }
        let class_id = self.u(unit).class_id;
        let empty = Vec::new();
        let items = self.st.combat.summon.equipment.get(&unit).unwrap_or(&empty);
        if crate::item::equip::monster_equip_action(&data.tables, loc, &item, items, class_id) != 1 {
            return false;
        }
        item.place_on_body(loc);
        item.flags |= item_flag::RELOAD;
        self.st.combat.summon.equipment.entry(unit).or_default().push(item);
        self.refresh_monster_item_stats(unit, data);
        true
    }

    /// Shadows keep the attached lists so attacks can switch the active claw without
    /// reattaching equipment or reapplying its other bonuses.
    pub(crate) fn refresh_monster_item_stats(&mut self, unit: UnitId, data: &crate::item::ground::LootData) {
        let u = self.u(unit);
        let monster = UnitRef { kind: statlist_type::MONSTER, guid: u.guid, class_id: u.class_id };
        let empty = Vec::new();
        let items = self.st.combat.summon.equipment.get(&unit).unwrap_or(&empty);
        let (graph, root) = crate::item::stats::monster_graph(&data.tables, items, monster, u.base_stats());
        let stats = graph.bonuses(&data.tables.stat_costs, root);
        let flat_life = graph.flat_bonus(&data.tables.stat_costs, root, stat::MAXHP);
        let flat_mana = graph.flat_bonus(&data.tables.stat_costs, root, cstat::MAXMANA);
        let flat_stamina = graph.flat_bonus(&data.tables.stat_costs, root, cstat::MAXSTAMINA);
        let old_max = u.stat(stat::MAXHP);
        let before = u.item_stats.clone();
        item_events::sync_item_events(self.st, unit, &stats);
        let u = self.um(unit);
        u.item_stats = stats;
        u.flat_item_life = flat_life;
        u.flat_item_mana = flat_mana;
        u.flat_item_stamina = flat_stamina;
        u.weapon_graph = crate::item::stats::monster_can_dual_wield(u.class_id).then(|| Box::new(graph));

        self.monster_max_life_changed(unit, old_max);
        self.sync_item_auras(unit, &before);
    }

    /// Preserve a living monster's life fraction and recompute regeneration from
    /// whole points of the new maximum, even when a summon will refill life next.
    fn monster_max_life_changed(&mut self, unit: UnitId, old_max: i32) {
        let regen = self.st.class_rules(unit).class.damage_regen;
        let u = self.um(unit);
        let new_max = u.stat(stat::MAXHP);
        let hp = u.stat(stat::HITPOINTS);
        if old_max > 0 && old_max != new_max && hp > 0 {
            let scaled = (new_max as f32 / old_max.max(0x100) as f32 * hp as f32) as i32;
            u.set(stat::HITPOINTS, scaled.max(1).min(new_max));
            if regen != 0 {
                u.set(stat::HPREGEN, (new_max >> 8).wrapping_mul(regen) >> 4);
            }
        }
    }

    // Pet updates and skill targets.

    /// Classic town movement, including a portal exit, can be interrupted
    /// by an item or object cast. Skill startup still checks town permission.
    fn can_start_static_skill(&self, player: UnitId) -> bool {
        let mode = self.u(player).mode;
        self.combat_rules().is_some()
            && (matches!(mode, pmode::NEUTRAL | pmode::TOWN_NEUTRAL | pmode::WALK | pmode::RUN)
                || mode == pmode::TOWN_WALK && !self.st.rules.native_d2r)
    }

    /// Start the selected hand's skill on a ground item using its position as the target point.
    pub(crate) fn skill_on_ground_item_hand(&mut self, player: UnitId, left: bool, guid: u32) {
        let Some(item) = self.st.loot.as_ref().and_then(|l| l.find(guid).map(|i| &l.items[i])) else { return };
        let (pos, room) = (item.item.pos, item.room);
        let Some(selected) = self.begin_skill_command(player, left, pos, room) else { return };
        if !self.can_start_static_skill(player) {
            return;
        }
        let Some(arms) = self.st.combat.arms.get(&player).cloned() else { return };
        let Ok(skill_id) = self.cast_usability_hand(player, left, selected) else { return };
        // Item targets require `TargetItem` (flag byte 3 bit 3).
        if !self.skill_row(skill_id).target_item() {
            return;
        }
        self.cancel_interaction(player);
        self.st.combat.summon.item_target.insert(player, guid);
        self.st.combat.sorc.cursor.insert(player, pos);
        self.start_skill_hand(player, None, left, skill_id, &arms);
    }

    /// Start the selected hand's skill at the targeted object's static position.
    pub(crate) fn skill_on_object_hand(&mut self, player: UnitId, left: bool, guid: u32) {
        let Some(&SkillObject { pos, targetable }) = self.st.combat.summon.skill_objects.get(&guid) else { return };
        let Some(selected) = self.begin_skill_command(player, left, pos, None) else { return };
        if !self.can_start_static_skill(player) {
            return;
        }
        let Some(arms) = self.st.combat.arms.get(&player).cloned() else { return };
        let Ok(skill_id) = self.cast_usability_hand(player, left, selected) else { return };
        // Object targets also require `TargetItem` (flag byte 3 bit 3).
        if !self.skill_row(skill_id).target_item() {
            return;
        }
        self.cancel_interaction(player);
        // The click still starts mode processing. Target validation clears an
        // unselectable object before the start function tests for a target.
        if !self.st.rules.native_d2r {
            self.st.combat.summon.item_target.remove(&player);
        }
        if targetable || self.st.rules.native_d2r {
            self.st.combat.summon.object_target.insert(player, guid);
        } else {
            self.st.combat.summon.object_target.remove(&player);
        }
        self.st.combat.sorc.cursor.insert(player, pos);
        self.start_skill_hand(player, None, left, skill_id, &arms);
    }

    pub(crate) fn life_percentage(&self, unit: UnitId) -> i32 {
        let u = self.u(unit);
        let max = u.stat(stat::MAXHP) >> 8;
        if max == 0 {
            return 0;
        }
        (u.stat(stat::HITPOINTS) >> 8).wrapping_mul(100) / max
    }

    /// Send 0x7F only to the AI owner when life changes by more than eight percentage points or
    /// reaches the seventh skipped update. Monsters do not send 0x90.
    pub(crate) fn send_pet_ally_info(&mut self, owner: UnitId, pet: UnitId) {
        let life = self.life_percentage(pet);
        if self.ai_owner(pet) != Some(owner) || self.u(pet).kind != UNIT_MONSTER {
            return;
        }
        let (stored, skipped) = self.st.combat.summon.life_sent.get(&pet).copied().unwrap_or((0, 0));
        if stored == life {
            return;
        }
        let delta = (life - stored).abs();
        let send = if delta > 8 {
            true
        } else {
            let skipped = skipped.wrapping_add(1);
            self.st.combat.summon.life_sent.insert(pet, (stored, skipped));
            skipped > 6
        };
        if !send {
            return;
        }
        self.st.combat.summon.life_sent.insert(pet, (life, 0));
        let Some(client) = self.u(owner).client else { return };
        let area = self.u(pet).room.and_then(|room| crate::monster::live::room_level(self.st, room)).unwrap_or(0) as u16;
        let guid = self.u(pet).guid;
        let life = if life >= 0xFFFF { 0xFFFF } else { life as u16 };
        let packet = d2_gs::d2gs_messages::ServerMessage::AllyPartyInfo(d2_gs::d2gs_messages::s2c::AllyPartyInfo {
            is_player: 0,
            life_percent: life,
            unit_id: guid as i32,
            area,
        });
        self.st.combat.direct.push((client, packet.encode()));
        let frame = self.now();
        self.summon_log(SummonEvent::Ally { frame, owner, guid, life, area });
    }

    /// Retain dead hirelings for revival, but skip their life polls until reactivated.
    fn send_ally_info(&mut self, owner: UnitId) {
        if !self.st.combat.summon.pets.contains_key(&owner) {
            return;
        }
        let rows = self.summon_rules().map(|r| r.pet_types.clone()).unwrap_or_default();
        for t in 1..rows.len() {
            if t == 7 {
                continue;
            }
            let guids = self.pet_lists(owner)[t].pets.clone();
            for guid in guids {
                let dead = self.find_monster(guid).is_none_or(|u| self.u(u).dead());
                if dead {
                    self.remove_pet_by_guid(owner, guid, false);
                }
            }
        }
        for (t, row) in rows.iter().enumerate().skip(1) {
            if row.flags & PETTYPE_PARTYSEND == 0 {
                continue;
            }
            let guids = self.pet_lists(owner)[t].pets.clone();
            for guid in guids {
                if let Some(pet) = self.find_monster(guid)
                    && !self.st.combat.summon.merc_dying.contains(&pet)
                {
                    self.send_pet_ally_info(owner, pet);
                }
            }
        }
    }

    fn send_party_info(&mut self, player: UnitId, party_life: &[(UnitId, i32)], include_owner: bool) {
        use crate::character::party_automap::AUTOMAP_DISTANCE;
        use crate::monster::live::{ai_view::collision_distance, room_level};
        use d2_gs::d2gs_messages::{ServerMessage, s2c};

        let recipient = &self.st.units[player as usize];
        let Some(client) = recipient.client else { return };
        let Some(&party) = self.st.combat.parties.get(&player) else { return };
        if party == NO_PARTY {
            return;
        }
        let Some(members) = self.st.combat.party_lists.get(&party) else { return };
        for &id in members {
            if (!include_owner && id == player) || self.st.combat.parties.get(&id) != Some(&party) {
                continue;
            }
            let ally = &self.st.units[id as usize];
            if ally.kind != UNIT_PLAYER || ally.client.is_none() {
                continue;
            }
            let area = ally.room.and_then(|room| room_level(self.st, room)).unwrap_or(0) as u16;
            let life = party_life.iter().find(|&&(unit, _)| unit == id).map_or_else(|| self.life_percentage(id), |&(_, life)| life);
            let distance = collision_distance(recipient.pos, size_x(self.st, recipient), ally.pos, size_x(self.st, ally));
            let cache = self.st.combat.party_life.entry(player).or_default();
            if cache.life_changed(ally.guid, life, area) {
                let packet = ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
                    is_player: 1,
                    life_percent: life.min(0xFFFF) as u16,
                    unit_id: ally.guid as i32,
                    area,
                });
                self.st.combat.direct.push((client, packet.encode()));
            }
            if distance > AUTOMAP_DISTANCE {
                let packet = ServerMessage::PartyAutomap(s2c::PartyAutomap {
                    unit_id: ally.guid,
                    x: ally.pos.0 as u32,
                    y: ally.pos.1 as u32,
                });
                self.st.combat.direct.push((client, packet.encode()));
            }
        }
    }

    /// A body uses the owner's client and party cache. Only the polling unit
    /// itself is excluded, so the owner can receive their own status here.
    pub(crate) fn broadcast_ally_info(&mut self, player: UnitId, body: u32, party_life: &[(UnitId, i32)]) {
        if body != 0 && !self.st.combat.corpses.iter().any(|c| c.owner == player && c.guid == body) {
            return;
        }
        self.send_party_info(player, party_life, body != 0);
        if body == 0 {
            self.send_ally_info(player);
        }
        let next = self.now().wrapping_add(ALLY_INFO_PERIOD);
        self.set_event_kind(player, EVENT_ALLY_INFO, next, body as i32, 0);
    }

    // ---- Amazon summons ----

    /// Summon a Decoy.
    pub(super) fn summon_decoy(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let (class, mode) = self.summon_class(skill_id);
        if class < 0 {
            return false;
        }
        let pet_type = self.summon_pet_type(skill_id);
        self.st.combat.do_done.insert(player);
        let row = self.skill_row(skill_id);
        let calc = self.skill_calc_value(player, row.petmax, skill_id, level);
        let cast = PetCast { owner: player, class, mode, flags: 0, at: (0, 0), pet_type, skill_calc: calc, function_id: 0 };
        let Some(summon) = self.create_summon(cast) else { return false };
        self.store_owner(summon, Some(player));
        let pct = self.skill_calc_value(player, row.calc[2], skill_id, level);
        let hp = apply_percent(self.u(player).stat(stat::MAXHP), pct, 100);
        let owner_level = self.u(player).stat(stat::LEVEL);
        let u = self.um(summon);
        u.set(stat::HITPOINTS, hp);
        u.set(stat::MAXHP, hp);
        u.set(stat::LEVEL, owner_level);
        self.set_summon_base_stats(player, summon, 0, level);
        self.apply_summon_buffs(player, summon, skill_id, level, 0);
        let duration = self.skill_calc_value(player, row.calc[1], skill_id, level);
        let frame = self.now().wrapping_add(duration as u32);
        self.set_event_kind(summon, EVENT_UMOD, frame, 0, 0);
        self.init_umods(summon, UMOD_MINION_DEATH, false);
        self.st.combat.summon.overlays.insert(summon, 0xAB);
        self.set_unit_overlay(summon, 0xAB);
        self.create_player_node(player, summon);
        true
    }

    /// Summon a Valkyrie.
    pub(super) fn summon_valkyrie(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        if self.u(player).kind != UNIT_PLAYER {
            return false;
        }
        let (class, mode) = self.summon_class(skill_id);
        if class < 0 {
            return false;
        }
        let pet_type = self.summon_pet_type(skill_id);
        self.st.combat.do_done.insert(player);
        let row = self.skill_row(skill_id);
        let calc = self.skill_calc_value(player, row.petmax, skill_id, level);
        let cast = PetCast { owner: player, class, mode, flags: 0, at: (0, 0), pet_type, skill_calc: calc, function_id: 0 };
        let Some(summon) = self.create_summon(cast) else { return false };
        self.set_summon_base_stats(player, summon, 0, level);
        let item_level = self.skill_calc_value(player, row.calc[1], skill_id, level);
        self.apply_summon_buffs(player, summon, skill_id, level, item_level);
        self.remove_kind(summon, EVENT_AI_THINK);
        let frame = self.now() + 0x14;
        self.set_event_kind(summon, EVENT_AI_THINK, frame, 0, 0);
        self.set_state(summon, STATE_VALKYRIE, true);
        self.store_owner(summon, Some(player));
        self.create_player_node(player, summon);
        true
    }

    /// Add an unassigned summon to its owner's node table. Leave existing membership intact.
    pub(crate) fn create_player_node(&mut self, owner: UnitId, summon: UnitId) {
        let Some(table) = self.st.combat.summon.player_table(owner) else { return };
        if self.st.ai.has_node(summon) {
            return;
        }
        self.st.combat.summon.create_unit_node(summon, table);
    }

    /// Move collision and link the monster to its new room immediately. Update client visibility
    /// at the next frame start.
    pub(crate) fn relocate_monster(&mut self, unit: UnitId, x: i32, y: i32) {
        if let Some(path) = self.um(unit).path.dynamic.take() {
            path.remove_unit_collision(&mut self.st.map);
        }
        self.um(unit).pos = (x, y);
        attach_monster_path(self.st, unit as usize);
        self.sync_monster_room(unit);
    }

    /// Link a repositioned monster to its path's room and preserve the old room for visibility.
    pub(in crate::monster::live) fn sync_monster_room(&mut self, unit: UnitId) {
        // Only where unit rooms are collision-map rooms (the world hosts, see
        // `State::map_rooms`); a single-grid area keeps the unit in its room.
        if !self.st.map_rooms {
            return;
        }
        let Some(room) = self.u(unit).path.dynamic.as_ref().and_then(|path| path.room) else { return };
        let old = self.u(unit).room;
        if old == Some(room as u32) {
            return;
        }
        if !self.st.relocated.iter().any(|&(u, _)| u == unit) {
            self.st.relocated.push((unit, old));
        }
        let link = crate::unit_guids::next_room_link();
        let u = self.um(unit);
        u.room = Some(room as u32);
        u.room_link = link;
    }

    /// Apply [`MonsterTraits`] from world population, including seeds, ownership and ordered
    /// modifiers. Replay initializers to update stats, skills and events without rerolling names.
    pub(crate) fn apply_world_traits(&mut self, t: &MonsterTraits) {
        let Some(unit) = self.find_monster(t.guid) else { return };
        // A newly placed Neutral monster already has its animation. Keep any earlier AI setup
        // or two-frame room wake, otherwise start the ordinary Neutral delay.
        if t.mode == Some(mode::NEUTRAL as i32) {
            self.schedule_neutral_think(unit);
        } else if t.mode == Some(mode::DEAD as i32) {
            self.place_dead_monster(unit);
        }
        // Initial alignment replaces a living ghost's temporary footprint while keeping
        // its movement mask. Other classes already have their interaction size.
        if !self.u(unit).dead() && self.st.class_rules(unit).class.base_id == 0x26 {
            crate::monster::live::refresh_monster_collision(self.st, unit);
        }
        if t.monster_type != 0 {
            self.set_monster_data_flags(unit, t.monster_type, true);
        }
        if !t.umods.is_empty() {
            self.st.combat.summon.umods.insert(unit, t.umods.iter().copied().take(9).collect());
        }
        if t.seed.is_some() || t.group_draws != 0 {
            let u = self.um(unit);
            if let Some((s0, s1)) = t.seed {
                u.seed = crate::seed::Seed::from_words(s0, s1);
            } else {
                for _ in 0..t.group_draws {
                    u.seed.draw();
                }
            }
            if let Some(ai) = u.ai.as_mut() {
                ai.seed = u.seed.clone();
            }
        }
        if let Some((owner, param, transfer)) = t.owner {
            let owner = self.find_monster(owner);
            self.assign_minion_owner(unit, owner, param, transfer);
        }
        if let Some(leader) = t.listed_by.and_then(|guid| self.find_monster(guid)) {
            self.add_minion_to_list(leader, Some(unit));
        }
        if let Some(leader) = t.ai_owner.and_then(|guid| self.find_monster(guid)) {
            self.set_owner_guid_and_type(unit, leader);
        }
        // The Ancients roll equipment at their creation level, before the unique level bonus.
        if t.hooks.contains(&PopulationHook::EquipFromClassTable) {
            self.equip_from_class_table(unit);
        }
        for &init in &t.umod_inits {
            self.umod_init(unit, init, true);
        }
        self.st.combat.monskill.name_seed.insert(unit, t.name_seed);
        if let Some(boss_no) = t.boss_no {
            self.st.combat.monskill.boss_no.insert(unit, boss_no);
        }
        // Other requested modes start after the spawn modifiers.
        if let Some(start) = t.mode.filter(|&m| !matches!(m as u32, mode::NEUTRAL | mode::DEAD)) {
            let (x, y) = self.u(unit).pos;
            let change = ModeChange { mode: start as u32, target: None, x, y, path_type: None };
            self.lifecycle_transition(unit, change, true);
            // Occupied rooms provisionally wake new units in Neutral. Check the actual
            // placement mode without moving eligible timers behind later spawns.
            if self.u(unit).pending_spawn && !self.can_wake_in_room(unit) {
                self.remove_kind(unit, EVENT_AI_THINK);
            }
        }
    }

    /// After restoring stats, recover minion links, AI, reward flags and node membership.
    /// Initialize only changed modifier slots and restore alignment and drop suppression.
    pub(crate) fn restore_world_record(&mut self, unit: UnitId, record: &crate::monster::live::inactive::InactiveMonster) {
        use crate::monster::live::inactive::{STATE_SENTINEL, type_flag};
        use crate::monster::live::quest_hooks;
        let flags = record.type_flags;
        // Replace the old minion list and owner with the saved links.
        self.st.combat.summon.minions.remove(&unit);
        if let Some(ai) = self.um(unit).ai.as_mut() {
            if flags & type_flag::OWNER_FLAG2 != 0 {
                ai.ai.set(2);
            }
            if flags & type_flag::OWNER_FLAG1 != 0 {
                ai.ai.set(1);
            }
            ai.ai.owner_ex_guid = record.owner.unwrap_or(NO_OWNER);
            ai.ai.owner_ex_type = UNIT_MONSTER;
        }
        if !record.minions.is_empty() {
            self.st.combat.summon.minions.insert(unit, record.minions.clone());
        }
        self.attach_ai(unit, record.ai_cmd_type);
        if record.ai_argument == STATE_SENTINEL {
            if record.ai_argument2 & 1 != 0 {
                self.st.combat.summon.set_flag(unit, uflag::NOXP, true);
            }
            if record.ai_argument2 & 2 != 0 {
                self.st.combat.summon.set_flag(unit, uflag::NOTC, true);
            }
        }
        let mut alignment = 0;
        if flags & type_flag::ALIGN2 != 0 {
            alignment = 2;
        }
        if flags & type_flag::ALIGN1 != 0 {
            alignment = 1;
        }
        if flags & type_flag::NODE != 0 {
            match alignment {
                2 => self.st.ai.add_node(unit, 8),
                1 => self.st.ai.add_node(unit, 9),
                _ => self.unported(unit, "RoomInitMonsters node table of alignment 0 (halts)"),
            }
        }
        for slot in 0..9 {
            let current = self.st.combat.summon.umods.get(&unit).and_then(|list| list.get(slot).copied()).unwrap_or(0);
            let umod = record.umods[slot];
            // Modifier zero leaves the slot empty and has no initializer.
            if current != umod && umod != 0 {
                self.init_umods(unit, umod, false);
            }
        }
        // The population has already applied the saved alignment to the region count.
        quest_hooks::set_alignment(self.st, unit, quest_hooks::swap_alignment_encoding(alignment), false);
        if record.notc {
            self.st.combat.summon.set_flag(unit, uflag::NOTC, true);
        }
    }

    /// Queue an AI command with its ID and four arguments.
    pub(crate) fn new_ai_cmd(&mut self, unit: UnitId, cmd: [i32; 5]) {
        self.st.ai.new_cmd(unit, cmd);
    }

    /// Remove the unit from its player or monster node table.
    pub(crate) fn free_unit_nodes(&mut self, unit: UnitId) {
        for list in self.st.combat.summon.player_nodes.values_mut() {
            list.retain(|&u| u != unit);
        }
        self.st.ai.remove_node(unit);
    }

    pub(crate) fn check_if_can_attack(&self, attacker: UnitId, target: UnitId) -> bool {
        self.st.check_if_can_attack(attacker, target)
    }
}

impl State {
    fn ai_owner(&self, unit: UnitId) -> Option<UnitId> {
        let ai = self.units[unit as usize].ai.as_ref()?;
        if ai.ai.owner_ex_guid == NO_OWNER {
            return None;
        }
        let (kind, guid) = (ai.ai.owner_ex_type, ai.ai.owner_ex_guid);
        let freed = &self.combat.summon.freed;
        self.units.iter().find(|u| u.kind == kind && u.guid == guid && !freed.contains(&u.id)).map(|u| u.id)
    }

    /// The last owner in the target's AI chain determines its side for damage and health updates.
    pub(in crate::monster::live) fn attack_target_owner(&self, target: UnitId) -> UnitId {
        let mut t = target;
        for _ in 0..16 {
            if self.units[t as usize].kind != UNIT_MONSTER {
                break;
            }
            match self.ai_owner(t) {
                Some(owner) if owner != t => t = owner,
                _ => break,
            }
        }
        t
    }

    /// Resolve a monster attacker to its AI owner and follow the target's full owner chain before
    /// comparing allegiances. Player pairs use hostility flags.
    pub(in crate::monster::live) fn check_if_can_attack(&self, attacker: UnitId, target: UnitId) -> bool {
        let mut a = attacker;
        if self.units[a as usize].kind == UNIT_MONSTER
            && let Some(owner) = self.ai_owner(a)
        {
            a = owner;
        }
        let t = self.attack_target_owner(target);
        if a == t {
            return false;
        }
        // Check hostility bit 8 between players.
        if self.units[a as usize].kind == UNIT_PLAYER && self.units[t as usize].kind == UNIT_PLAYER {
            let guid = self.units[t as usize].guid;
            return self
                .combat
                .player_lists
                .get(&a)
                .and_then(|list| list.iter().find(|entry| entry.guid == guid))
                .is_some_and(|entry| entry.relationship_flags & crate::egress::frame::relation::HOSTILE != 0);
        }
        // Live alignment domain: 0 hostile, 1 player side, 2 neutral.
        let (x, y) = (self.attack_alignment(a), self.attack_alignment(t));
        let ally = (x == 0 && y == 0) || (x == 1 && y == 1);
        !ally
    }

    pub(in crate::monster::live) fn attack_alignment(&self, unit: UnitId) -> i32 {
        if self.units[unit as usize].kind == UNIT_PLAYER { 1 } else { quest_hooks::alignment(self, unit) }
    }
}

impl Ctx<'_> {
    /// Remove a killed summon from its player's pet list before death processing.
    pub(crate) fn kill_monster_by(&mut self, victim: UnitId, attacker: Option<UnitId>, remove_from_owner: bool) {
        let m = self.u(victim).mode;
        if m == mode::DEATH || m == mode::DEAD || !self.st.class_rules(victim).class.flag(crate::monster::tables::flag::KILLABLE) {
            return;
        }
        if remove_from_owner
            && let Some(owner) = self.ai_owner(victim).filter(|&o| self.u(o).kind == UNIT_PLAYER)
        {
            self.remove_pet_from_unit(owner, victim);
        }
        self.kill_monster_core(victim, attacker);
    }
}

impl crate::monster::live::Area {
    /// Native games and hosts without world callbacks finish pending pickups at
    /// the item turn. Leave their other skill requests for the owning host.
    pub(crate) fn telekinesis_picks(&mut self, game: &mut crate::egress::frame::Game) {
        use super::skill_base::WorldSkillUse;
        let picks: Vec<_> = self.st.combat.world_skill_uses
            .extract_if(.., |(_, request)| matches!(request, WorldSkillUse::Pickup(_)))
            .collect();
        for (client, request) in picks {
            if let WorldSkillUse::Pickup(guid) = request {
                self.telekinesis_pick(game, client, guid);
            }
        }
    }

    pub(crate) fn telekinesis_pick(&mut self, game: &mut crate::egress::frame::Game, client: usize, guid: u32) {
        let Some((unit, picker)) = self.picker(game, client) else { return };
        let Some(loot) = self.st.loot.as_mut() else { return };
        let ammunition = !self.st.rules.native_d2r && loot.can_refill_arms(guid);
        loot.pick_to_inventory(&mut self.st.map, client, &picker, guid);
        self.st.combat.summon.telekinesis_done.push((client, guid));
        let frame = game.frame;
        for (_, what) in loot.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit, what });
        }
        let inventory = loot.inventory(client);
        if !self.st.rules.native_d2r && (inventory.sound.is_some() || inventory.refresh) {
            crate::egress::frame::link_unit(game, client);
        }
        for packet in std::mem::take(&mut inventory.direct) {
            game.clients[client].queue_packet(&packet);
        }
        if !self.sync_active_pickup(game, client, unit, guid) && ammunition {
            super::item_bridge::sync_arms(&mut self.st, unit);
        }
    }
}
