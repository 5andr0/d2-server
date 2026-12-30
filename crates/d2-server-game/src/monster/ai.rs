//! Monster AI selects targets, checks movement and combat range, then dispatches one think
//! function. World queries, timers and mode changes go through [`AiHost`].

use super::boundary::B;
use super::ai_special::{ai_function_from_table, check_if_boss_needs_to_teleport, get_target_hidden};
use super::general_ai_table::GENERAL_AI;
use crate::seed::Seed;

pub(crate) type UnitId = u32;

/// Monster animation modes used by AI.
pub(crate) mod mode {
    pub(crate) const DEATH: u32 = 0;
    pub(crate) const NEUTRAL: u32 = 1;
    pub(crate) const WALK: u32 = 2;
    pub(crate) const ATTACK1: u32 = 4;
    pub(crate) const GET_HIT: u32 = 3;
    pub(crate) const ATTACK2: u32 = 5;
    pub(crate) const BLOCK: u32 = 6;
    pub(crate) const CAST: u32 = 7;
    pub(crate) const SKILL1: u32 = 8;
    pub(crate) const SKILL2: u32 = 9;
    pub(crate) const SKILL3: u32 = 10;
    pub(crate) const SKILL4: u32 = 11;
    pub(crate) const DEAD: u32 = 12;
    pub(crate) const KNOCKBACK: u32 = 13;
    pub(crate) const SEQUENCE: u32 = 14;
    pub(crate) const RUN: u32 = 15;
}

pub(crate) const UNIT_PLAYER: u32 = 0;
pub(crate) const UNIT_MONSTER: u32 = 1;
pub(super) const UNITSTAT_ITEM_MAGICBONUS: u32 = 80;
pub(crate) const STATE_STUNNED: u32 = 21;
pub(crate) const STATE_UNINTERRUPTABLE: u32 = 54;
pub(crate) const STATE_DECREPIFY: u32 = 60;
pub(super) const STATE_CHANGE_CLASS: u32 = 142;
pub(super) const STAT_SHORT_PARAM1: u32 = 355;
/// Event that schedules a monster's next decision.
pub(crate) const EVENT_AI_THINK: u32 = 2;
const COLLIDE_DOOR: u32 = 0x800;
pub(super) const LEVEL_BURIAL_GROUNDS: i32 = 17;
pub(super) const NO_OWNER: u32 = u32::MAX;

/// AI dispatch entry. An empty name means the handler is absent.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AiListEntry {
    pub(crate) kind: TargetKind,
    pub(crate) init: &'static str,
    pub(crate) main: &'static str,
    pub(crate) secondary: &'static str,
}

/// Target selection strategy for a dispatch entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TargetKind {
    Default,
    Basic,
    Advanced,
    Multilayer,
    Hidden,
}

/// The MonStats/MonStats2 fields the pipeline reads (one copy per class).
#[derive(Clone, Debug, Default)]
pub(crate) struct MonStatsAi {
    pub(crate) ai: i16,
    /// MonStats flags at 0x0C. Bits 1 and 3 indicate melee and door opening.
    pub(crate) flags: [u8; 4],
    pub(crate) aidist: [u8; 3],
    pub(crate) aip: [[i16; 3]; 8],
    /// MonStats2 mode flags (mDT).
    pub(crate) mdt: [u8; 2],
    /// MonStats2 flag word at 0x04.
    pub(crate) flags2: u32,
    /// Base monster class (MonStats BaseId).
    pub(crate) base_id: i16,
    /// Next class in the difficulty upgrade chain.
    pub(crate) next_in_class: i16,
    pub(crate) minion: [i16; 2],
    pub(crate) velocity: i16,
    pub(crate) run: i16,
    pub(crate) missiles: [i16; 8],
    pub(crate) align: u8,
    pub(crate) threat: u8,
    pub(crate) aidel: [u8; 3],
    pub(crate) level: [i16; 3],
    pub(crate) skills: [i16; 8],
    pub(crate) sk_mode: [u8; 8],
    pub(crate) sk_seq: [i16; 8],
    pub(crate) sk_lvl: [u8; 8],
    /// MonStats2.MeleeRng.
    pub(crate) melee_rng: u8,
}

impl MonStatsAi {
    /// Tests a MonStats flag by bit index.
    pub(super) fn flag(&self, bit: usize) -> bool {
        self.flags[bit >> 3] & (1 << (bit & 7)) != 0
    }

    /// Tests a mode bit, treating missing bytes as clear.
    pub(super) fn mdt_flag(&self, bit: usize) -> bool {
        self.mdt.get(bit >> 3).is_some_and(|b| b & (1 << (bit & 7)) != 0)
    }

    pub(super) fn aip(&self, k: usize, difficulty: u8) -> i32 {
        i32::from(self.aip[k][usize::from(difficulty)])
    }
}

/// Persistent AI state shared across decisions.
#[derive(Clone, Debug)]
pub(crate) struct AiGeneral {
    pub(crate) function_id: i32,
    pub(crate) flags: u32,
    pub(crate) owner_guid: u32,
    pub(crate) owner_type: u32,
    pub(crate) arg0: i32,
    pub(crate) arg1: i32,
    pub(crate) arg2: i32,
    /// Summoner or pack leader identity.
    pub(crate) owner_ex_guid: u32,
    pub(crate) owner_ex_type: u32,
    /// Attached handler. None selects the main handler for `function_id`.
    pub(crate) function: Option<&'static str>,
    /// Class summoned by a spawner or Nihlathak.
    pub(crate) generic_spawner: i32,
}

impl Default for AiGeneral {
    fn default() -> Self {
        Self {
            function_id: 0,
            flags: 0,
            owner_guid: NO_OWNER,
            owner_type: 0,
            arg0: 0,
            arg1: 0,
            arg2: 0,
            owner_ex_guid: NO_OWNER,
            owner_ex_type: UNIT_MONSTER,
            function: None,
            generic_spawner: 0,
        }
    }
}

impl AiGeneral {
    /// Argument numbers start at one, unlike the stored fields.
    pub(super) fn set_argument(&mut self, number: i32, value: i32) {
        match number {
            1 => self.arg0 = value,
            2 => self.arg1 = value,
            3 => self.arg2 = value,
            _ => {}
        }
    }

    /// Tests a bit in the 16-bit AI flags.
    pub(super) fn has(&self, flag: u16) -> bool {
        (self.flags as u16) & flag != 0
    }

    /// Enables an AI flag.
    pub(super) fn set(&mut self, flag: u16) {
        self.flags = (self.flags & !0xFFFF) | u32::from((self.flags as u16) | flag);
    }

    pub(super) fn clear(&mut self, flag: u16) {
        self.flags = (self.flags & !0xFFFF) | u32::from((self.flags as u16) & !flag);
    }
}

/// One active bit per spawn rectangle. A decision works on a clone of the monster,
/// but all monsters from that rectangle must observe the same bit.
#[derive(Clone, Debug, Default)]
pub(crate) struct SpawnVision(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl SpawnVision {
    pub(crate) fn active(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.0.store(active, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The monster unit as the AI sees it.
#[derive(Clone, Debug)]
pub(crate) struct AiMonster {
    pub(crate) id: UnitId,
    pub(crate) class_id: i32,
    pub(crate) mode: u32,
    pub(crate) act: u8,
    pub(crate) seed: Seed,
    pub(crate) ai: AiGeneral,
    pub(crate) stats: MonStatsAi,
    pub(crate) vision: Option<SpawnVision>,
    /// Unit flags visible to the AI.
    pub(crate) flags: u32,
}

/// Requested mode change with the caller's target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ModeChange {
    pub(crate) mode: u32,
    pub(crate) target: Option<UnitId>,
    pub(crate) x: i32,
    pub(crate) y: i32,
    /// Optional path type override. None keeps the default for this mode.
    pub(crate) path_type: Option<i32>,
}

/// Temporary state for a single decision.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AiParam {
    pub(crate) target: Option<UnitId>,
    pub(crate) distance: i32,
    pub(crate) engaged: bool,
}

/// Result of one AI decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AiOutcome {
    Done,
    /// Initial checks ran, but the named handler or target selector is unavailable.
    Unported(&'static str),
}

/// Summit progress for the acting Ancient's class at the start of a decision.
#[derive(Clone, Copy, Default)]
pub(crate) struct ColossalStatus {
    pub(crate) defeated: u8,
    pub(crate) heal: u8,
    pub(crate) summoned: u8,
    pub(crate) survivor: bool,
}

/// World queries and effects used by AI handlers.
pub(crate) trait AiHost {
    fn frame(&self) -> u32;
    fn difficulty(&self) -> u8;
    fn native_d2r(&self) -> bool {
        false
    }
    fn colossal_status(&self, _index: usize) -> ColossalStatus {
        ColossalStatus::default()
    }
    fn colossal_healed(&mut self, _index: usize) {}
    fn colossal_end_burst(&mut self) {}
    /// Swap the requested Nest count, so a failed start can restore the old request.
    fn colossal_pending(&mut self, _index: usize, _count: u8) -> u8 {
        0
    }
    fn colossal_spirit(&mut self, _monster: &mut AiMonster) {}
    fn colossal_cast(&mut self, _monster: &mut AiMonster, _skill: i32, _level: i32) {}
    /// Find a hostile in reach of both the demon and its owner.
    fn generic_pet_target(&mut self, _pet: UnitId, _owner: UnitId, _leash: i32) -> Option<UnitId> {
        None
    }
    /// Validate the native pet skill against the available targets before changing mode.
    fn generic_pet_skill(&mut self, _pet: UnitId, _target: UnitId, _skill: i32) -> bool {
        false
    }
    /// Whether a unit has the given state.
    fn unit_state(&self, unit: UnitId, state: u32) -> bool;
    /// Whether the server function `srvdofunc` grants `state`.
    fn state_granted_by(&self, _srvdofunc: i32, _state: u32) -> bool {
        true
    }
    /// Whether no skill has taken over an engine-written state.
    fn state_unclaimed(&self, _state: u32) -> bool {
        true
    }
    /// The state of an attached rider.
    fn attached_state(&self) -> Option<u32> {
        Some(crate::monster::states::vanilla::ATTACHED)
    }
    fn unit_type(&self, unit: UnitId) -> u32;
    fn unit_act(&self, unit: UnitId) -> u8;
    fn unit_mode(&self, unit: UnitId) -> u32;
    /// Position on the dynamic path.
    fn position(&self, unit: UnitId) -> (i32, i32);
    /// Unit width used in distance checks.
    fn unit_size_x(&self, unit: UnitId) -> i32;
    /// Current room, if the unit is placed.
    fn room(&self, unit: UnitId) -> Option<u32>;
    fn room_level(&self, room: u32) -> i32;
    fn room_los_draw(&self, room: u32) -> bool;
    /// Spawn rectangle for a target scan on behalf of another unit.
    fn spawn_vision(&self, _unit: UnitId) -> Option<SpawnVision> {
        None
    }
    fn room_in_town(&self, room: u32) -> bool;
    fn adjacent_rooms(&self, room: u32) -> Vec<u32>;
    /// IDs of the last four units to die in the room.
    fn room_last_dead(&self, room: u32) -> [u32; 4];
    /// Levels.txt MonSpcWalk.
    fn level_mon_spc_walk(&self, level: i32) -> u8;
    /// Looks up a unit by type and GUID.
    fn find_unit(&self, kind: u32, guid: u32) -> Option<UnitId>;
    /// Whether the unit is dead or dying.
    fn is_dead(&self, unit: UnitId) -> bool;
    /// Host alignment. Zero is hostile. Use StatsGetAlignment to distinguish neutral from good.
    fn alignment(&self, unit: UnitId) -> i32;
    /// Units in table order, starting at the head and following previous links.
    fn unit_node_chain(&self, table: usize) -> Vec<UnitId>;
    /// Tests the masked collision between two units.
    fn collision_blocks(&self, unit: UnitId, other: UnitId, mask: u32) -> bool;
    /// Tests melee reach with no extra range.
    fn in_melee_range(&self, unit: UnitId, target: UnitId) -> bool;
    /// Footprint used for collision checks.
    fn collision_pattern(&self, unit: UnitId) -> u32;
    /// Tests whether the footprint is blocked at the given cell.
    fn block_player(&self, room: Option<u32>, x: i32, y: i32, pattern: u32, mask: u32) -> bool;
    /// Refresh the collision result for a stationary path or read the last movement result.
    fn path_collision_flags(&mut self, unit: UnitId) -> u32;
    fn ai_state(&self, unit: UnitId) -> i32;
    /// Tests monster type membership.
    fn check_monster_type(&self, unit: UnitId, kind: u16) -> bool;
    /// Whether the unit is marked as a boss.
    fn unit_is_marked_boss(&self, unit: UnitId) -> bool;
    /// Whether the monster has a clear hit on the target.
    fn can_hit_target(&self, unit: UnitId, target: UnitId) -> bool;
    /// Summoner or pack leader.
    fn ai_owner_unit(&self, unit: UnitId) -> Option<UnitId>;
    /// Five arguments of the current AI command.
    fn ai_cmd(&self, unit: UnitId) -> Option<[i32; 5]>;

    /// Special-state target lookup retained for host compatibility. The active scan runs in
    /// `ai_scan`.
    #[allow(dead_code)]
    fn find_switch_ai_target(&mut self, unit: UnitId, need_los: bool) -> Option<(UnitId, i32)>;
    /// Validation may replace `best` even on failure. Retained for host compatibility with
    /// `ai_scan`.
    #[allow(dead_code)]
    fn validate_switch_target(
        &mut self,
        unit: UnitId,
        best: &mut Option<UnitId>,
        best_dist: &mut i32,
        candidate: UnitId,
        candidate_dist: i32,
    ) -> bool;
    /// Non-hostile threat scan and switch validation. Retained for host compatibility with
    /// `ai_scan`.
    #[allow(dead_code)]
    fn threat_scan(&mut self, unit: UnitId, need_los: bool) -> (Option<UnitId>, i32);
    /// Alternative target with a clear line to `target`.
    fn los_alternative(&mut self, unit: UnitId, target: UnitId) -> Option<(UnitId, i32)>;
    /// Nearest door within `radius`.
    fn nearest_door(&mut self, unit: UnitId, radius: u32) -> Option<UnitId>;
    /// Objects.txt MonsterOK for the door's class.
    fn object_monster_ok(&self, object: UnitId) -> bool;
    /// Interacts with an object on behalf of the unit.
    fn interact(&mut self, unit: UnitId, kind: u32, object: UnitId);
    /// Retained for host compatibility. Boss teleport checks run in `ai_special`.
    #[allow(dead_code)]
    fn boss_emergency_teleport(&mut self, monster: &mut AiMonster, param: &AiParam) -> bool;

    fn remove_timers(&mut self, unit: UnitId, kind: u32);
    fn set_event(&mut self, unit: UnitId, kind: u32, frame: u32);
    /// Applies the mode change, including skill reset and path selection.
    fn transition(&mut self, monster: &mut AiMonster, change: ModeChange, reset: bool) -> i32;
    /// Kill the acting monster and remove it from its owner's pet list.
    fn server_kill_monster(&mut self, monster: &mut AiMonster, attacker: Option<UnitId>) {
        self.call(B::ServerKillMonster, &[monster.id as i32, super::ai_move::arg(attacker), 1]);
    }
    /// Change the acting monster's class during its decision.
    fn transform_self(&mut self, monster: &mut AiMonster, class: i32, mode: i32) {
        self.call(B::MonsterTransformMonsterClass, &[monster.id as i32, class, mode]);
    }
    /// Sets the number of path steps.
    fn set_step_num(&mut self, unit: UnitId, steps: u8);
    /// Overrides path type, speed and step count.
    fn set_path_overrides(&mut self, unit: UnitId, path_type: i32, velocity: i32, steps: u8);
    /// Clears the path overrides.
    fn reset_path_overrides(&mut self, unit: UnitId);
    /// Orders a walk offset from the target.
    fn walk_towards_unit_offset(&mut self, unit: UnitId, target: Option<UnitId>, offset: u8, flag: i32)
    -> i32;
    fn free_ai(&mut self, unit: UnitId);
    /// Queues a sound for the unit update.
    fn attach_event_sound(&mut self, unit: UnitId, sound: u32);
    /// Creates a minion with the given command.
    fn create_minion(&mut self, unit: UnitId, cmd_id: i32);
    /// Creates and fills an AI command.
    fn create_ai_cmd(&mut self, unit: UnitId, cmd_id: i32);

    /// Other host operations keyed by [`B`]. Unit arguments use GUIDs (0 for none), rooms use IDs
    /// (-1 for none) and skills use `0x10000 | id` (0 for none).
    fn call(&mut self, _b: B, _args: &[i32]) -> i32 {
        0
    }
    /// The seed of another unit (the monster's own seed is `AiMonster::seed`).
    fn unit_seed(&mut self, _unit: UnitId) -> Option<&mut Seed> {
        None
    }
    /// The AI general record of another monster.
    fn monster_ai(&mut self, _unit: UnitId) -> Option<&mut AiGeneral> {
        None
    }
    fn unit_class(&self, _unit: UnitId) -> i32 {
        0
    }
    /// Host unit flags, separate from the acting monster's working copy.
    fn unit_flags(&self, _unit: UnitId) -> u32 {
        0
    }
    /// Update the host unit's flags.
    fn set_unit_flags(&mut self, _unit: UnitId, _flags: u32) {}
    /// Missile range, or None for a missing row.
    fn missile_range(&self, _missile: i32) -> Option<i32> {
        None
    }
    /// Nearby candidates before applying the unit filter.
    fn find_cull_range(&mut self, _room: i32, _x: i32, _y: i32, _radius: i32) -> Vec<UnitId> {
        Vec::new()
    }
    /// Formation writes can address the thinking monster or another group member.
    fn set_ai_argument(&mut self, _actor: &mut AiMonster, unit: UnitId, number: i32, value: i32) {
        self.call(B::SetAiArgument, &[unit as i32, number, value]);
    }
    /// Each completed formation grants a separate timed bonus to its player target.
    fn grant_wisp_magic_find(&mut self, player: UnitId, bonus: i32, expire: i32) {
        let guid = self.unit_guid(player);
        let list = self.call(B::AllocStatList, &[2, expire, UNIT_PLAYER as i32, guid as i32]);
        if list != 0 {
            self.call(B::D2AddStatToStatsListEx, &[list, UNITSTAT_ITEM_MAGICBONUS as i32, bonus, 0]);
            self.call(B::StatsSetStatListTimeout, &[list, expire]);
            self.set_event(player, 12, expire as u32);
            self.call(B::StatListAttachStatListToUnit, &[player as i32, list, 1]);
        }
    }
    /// Quest spawn coordinates for the Dark Wanderer.
    fn dark_wanderer_spawn(&mut self, _unit: UnitId) -> Option<(i32, i32)> {
        None
    }
    /// Changes another monster's mode.
    fn transition_unit(&mut self, _unit: UnitId, _change: ModeChange, _reset: bool) -> i32 {
        0
    }
    /// Resolves the spawn class, position and mode. `class_callback` supplies the class when a
    /// callback is present.
    fn spawn_parameters(&mut self, _unit: UnitId, _class_callback: Option<i32>) -> (i32, i32, i32, u32) {
        (0, 0, 0, mode::NEUTRAL)
    }
    /// The MonStats row of a monster class.
    fn monster_stats(&self, _class: i32) -> Option<MonStatsAi> {
        None
    }

    /// Units in room list order.
    fn room_units(&self, _room: u32) -> Vec<UnitId> {
        Vec::new()
    }

    /// Controlled units in room client order.
    fn room_clients(&self, _room: u32) -> Vec<UnitId> {
        Vec::new()
    }

    /// Minion GUIDs in list order.
    fn minion_guids(&self, _unit: UnitId) -> Vec<u32> {
        Vec::new()
    }

    /// Nearest free point and its room, including neighboring rooms.
    fn free_coordinates(&mut self, room: i32, x: i32, y: i32, size: i32, mask: i32, flag: i32) -> Option<(i32, i32, i32)> {
        let found = self.call(B::GetFreeCoordinatesWithNeighboorRooms, &[room, x, y, size, mask, flag]);
        (found >= 0).then_some((found, x, y))
    }

    /// Nearest free point and its room using the specified search increment.
    fn free_coordinates_increment(&mut self, room: i32, x: i32, y: i32, size: i32, mask: i32, step: i32) -> Option<(i32, i32, i32)> {
        let found = self.call(B::GetFreeCoordinatesWithIncrementValue, &[room, x, y, size, mask, step]);
        (found >= 0).then_some((found, x, y))
    }

    /// Room origin and dimensions in x, y order.
    fn room_coordinates(&mut self, _room: i32) -> [i32; 4] {
        [0; 4]
    }

    /// Owner's pets resolved in pet list order.
    fn pets(&self, _owner: UnitId) -> Vec<UnitId> {
        Vec::new()
    }
    /// Current index and twenty positions in the player's movement history.
    fn player_position_history(&self, _unit: UnitId) -> (u8, [(i32, i32); 20]) {
        (0, [(0, 0); 20])
    }
    /// Player coordinates used for map discovery.
    fn player_reveal_coords(&self, _unit: UnitId) -> (i32, i32) {
        (0, 0)
    }
    /// Extended unit flags.
    fn unit_flags_ex(&self, _unit: UnitId) -> u32 {
        0
    }
    fn set_unit_flags_ex(&mut self, _unit: UnitId, _flags: u32) {}
    /// Aura range formula for a valid skill row.
    fn skill_aura_range_calc(&self, _skill: i32) -> i32 {
        0
    }
    /// Server missile in the specified skill slot.
    fn skill_srv_missile(&self, _skill: i32, _index: usize) -> i16 {
        -1
    }
    /// Missile row count.
    fn missiles_count(&self) -> i32 {
        0
    }
    fn upgrade_anim_flags(&mut self, _unit: UnitId) -> (u32, u32) {
        (0, 1)
    }

    /// Level behavior variant, or -1 before the first roll.
    fn monster_region_behavior(&self, _level: i32) -> i32 {
        -1
    }
    /// Stores the level's behavior variant.
    fn set_monster_region_behavior(&mut self, _level: i32, _kind: i32) {}

    /// Monster class row count.
    fn monstats_count(&self) -> i32 {
        0
    }

    /// Skill row count.
    fn skills_count(&self) -> i32 {
        0
    }

    /// The Skills.txt fields the AI reads: (flag byte 0x08, srvdofunc).
    fn skill_row(&self, _skill: i32) -> Option<(u8, i16)> {
        None
    }

    /// Skills.txt aurastate, auratargetstate and attackrank of a skill with a row.
    fn skill_aura(&self, _skill: i32) -> Option<(i16, i16, u8)> {
        None
    }

    /// Appearance component at `index`.
    fn monster_component(&self, _unit: UnitId, _index: usize) -> u8 {
        0
    }

    /// GUID stored in AI arguments that track a unit.
    fn unit_guid(&self, unit: UnitId) -> u32 {
        unit
    }

    /// Attach the monster's new class to its active class-change state.
    fn attach_class_change_list(&mut self, unit: UnitId, class: i32) {
        let guid = self.unit_guid(unit) as i32;
        let list = self.call(B::AllocStatList, &[0, 0, UNIT_MONSTER as i32, guid]);
        if list != 0 {
            self.call(B::StatListAttachStatListToUnit, &[unit as i32, list, 1]);
            self.call(B::SetState, &[list, STATE_CHANGE_CLASS as i32]);
            self.call(B::D2AddStatToStatsListEx, &[list, STAT_SHORT_PARAM1 as i32, class, 0]);
        }
    }

    /// Searches for a random spawn point. None indicates that placement failed.
    fn spawn_random_position(&mut self, room: i32, coords: i32, base_id: i32, flag: i32) -> Option<(i32, i32)> {
        let _ = self.call(B::SpawnFindRandomPositionForMonster, &[room, coords, base_id, flag]);
        None
    }
    /// Searches from a supplied point for Baal's teleport. The default ignores the starting point.
    fn spawn_random_position_at(
        &mut self,
        room: i32,
        coords: i32,
        base_id: i32,
        flag: i32,
        _x: i32,
        _y: i32,
    ) -> Option<(i32, i32)> {
        self.spawn_random_position(room, coords, base_id, flag)
    }
    /// Resolves spawn parameters with an initial class, randomization argument, unit seed and
    /// optional class callback result. The default ignores the first three inputs.
    fn spawn_parameters_for(&mut self, unit: UnitId, _class: i32, _rand: i32, _seed: &mut Seed, class_callback: Option<i32>) -> (i32, i32, i32, u32) {
        self.spawn_parameters(unit, class_callback)
    }
    /// Monster class for a SuperUniques row, or None if missing.
    fn super_unique_class(&self, _index: i32) -> Option<i32> {
        None
    }
    /// Monster classes in the level's region.
    fn monster_region_classes(&self, _level: i32) -> Vec<i32> {
        Vec::new()
    }

    /// Updates one argument of the current AI command.
    fn set_ai_cmd_arg(&mut self, _unit: UnitId, _index: usize, _value: i32) {}
    /// Owner identified by type and GUID when extended flag bit 10 is set.
    fn unit_owner(&self, _unit: UnitId) -> Option<UnitId> {
        None
    }
    /// Formula at the requested index of a skill row.
    fn skill_calc(&self, _skill: i32, _index: usize) -> i32 {
        0
    }
    /// Zero-based index into the skill row's parameter array.
    fn skill_param(&self, _skill: i32, _index: usize) -> i32 {
        0
    }
    /// State row count.
    fn states_count(&self) -> i32 {
        0
    }
    /// Whether expansion rules apply.
    fn expansion(&self) -> bool {
        true
    }
    /// Hireling.txt fields for the expansion, type and level, or None if missing.
    fn hireling_row(&self, _expansion: bool, _kind: i32, _level: i32) -> Option<HirelingRow> {
        None
    }
    /// Pet type for an owner's pet GUID, or None without pet data.
    fn player_pet_type(&self, _owner: UnitId, _guid: u32) -> Option<i32> {
        None
    }
    /// A Skills.txt field of a skill row in range (0 otherwise).
    fn skill_txt(&self, _skill: i32, _field: SkillField) -> i32 {
        0
    }
    /// Whether the unit has a skill list.
    fn has_skill_list(&self, _unit: UnitId) -> bool {
        true
    }
    /// PetType.txt row count.
    fn pet_types_count(&self) -> i32 {
        0
    }
    /// States.txt group of a state in range.
    fn state_group(&self, _state: i32) -> i16 {
        0
    }
    /// MonStats drain for this difficulty, or None without a row.
    fn monster_drain(&self, _unit: UnitId, _difficulty: u8) -> Option<u8> {
        None
    }
    /// First command whose argument 0 matches `id`. Search starts after the current command and
    /// checks it last.
    fn find_ai_cmd(&self, unit: UnitId, id: i32) -> Option<[i32; 5]> {
        self.ai_cmd(unit).filter(|c| c[0] == id)
    }
    /// Updates an argument of the first matching command in ring order.
    fn set_found_ai_cmd_arg(&mut self, unit: UnitId, id: i32, index: usize, value: i32) {
        if self.ai_cmd(unit).is_some_and(|c| c[0] == id) {
            self.set_ai_cmd_arg(unit, index, value);
        }
    }
    /// Process-wide counter shared by monster command scripts.
    fn ai_command_counter(&self) -> i32 {
        0
    }
    fn set_ai_command_counter(&mut self, _value: i32) {}
    /// Optional map AI entries in direction, x, y order.
    fn map_ai(&self, _unit: UnitId) -> Option<Vec<(i32, i32, i32)>> {
        None
    }
    /// Quest result and two output words. Only a nonzero result makes the words meaningful. Unit
    /// results occupy the first word.
    fn quest_out(&mut self, b: B, args: &[i32]) -> (i32, [i32; 2]) {
        (self.call(b, args), [0, 0])
    }
    /// Run Jerhyn's quest movement and return the default-AI and delay flags.
    fn jerhyn_ai(&mut self, monster: &mut AiMonster) -> [i32; 2] {
        self.quest_out(B::QuestJerhynNpcAILogic, &[monster.id as i32]).1
    }
    /// Unit's target table index.
    fn node_table_index(&self, _unit: UnitId) -> i32 {
        0
    }
    /// Whether a secondary AI record exists.
    fn has_monster_ai(&self, _unit: UnitId) -> bool {
        true
    }
    /// Reports the selected handler after targeting and distance checks.
    fn think_started(&mut self, _unit: UnitId, _function: &'static str) {}
}

/// Hireling.txt fields used for skill selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HirelingRow {
    pub(crate) level: i32,
    pub(crate) default_chance: i32,
    pub(crate) skills: [i32; 6],
    pub(crate) chance: [i32; 6],
    pub(crate) chance_per_level: [i32; 6],
    pub(crate) mode: [u8; 6],
}

/// Skills.txt fields read through [`AiHost::skill_txt`] (sign-extended as stored).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkillField {
    /// First flag byte (u8).
    Flags0,
    /// charclass (s8).
    CharClass,
    /// srvmissile[0] (s16).
    SrvMissile0,
    /// aurastat[0] (s16).
    AuraStat0,
    /// summon (s16).
    Summon,
    /// pettype (s8).
    PetType,
    /// reqlevel (s16).
    ReqLevel,
    /// delay (int).
    Delay,
    /// EType (u8).
    EType,
    /// aitype (u8).
    AiType,
    /// aibonus (s16).
    AiBonus,
}

pub(super) type Think<H> = fn(&mut H, &mut AiMonster, &AiParam);

const PORTED_THINK: [&str; 3] = ["ThinkZombie", "ThinkFallen", "ThinkQuillRat"];

fn think_function<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkZombie" => zombie::<H>,
        "ThinkFallen" => fallen::<H>,
        "ThinkQuillRat" => quill_rat::<H>,
        _ => {
            return super::ai_act1::think::<H>(name)
                .or_else(|| super::ai_act2::think::<H>(name))
                .or_else(|| super::ai_act3::think::<H>(name))
                .or_else(|| super::ai_act4::think::<H>(name))
                .or_else(|| super::ai_act5::think::<H>(name))
                .or_else(|| super::ai_act5_minions::think::<H>(name))
                .or_else(|| super::ai_act5_siege::think::<H>(name))
                .or_else(|| super::ai_pet::think::<H>(name))
                .or_else(|| super::ai_hire::think::<H>(name))
                .or_else(|| super::ai_shadow::think::<H>(name))
                .or_else(|| super::ai_npc::think::<H>(name))
                .or_else(|| super::ai_baal::think::<H>(name))
                .or_else(|| super::ai_boss::think::<H>(name))
                .or_else(|| super::ai_special::think::<H>(name))
                .or_else(|| super::ai_uber::think::<H>(name));
        }
    })
}

/// Dispatches a handler by name. Returns false for an unknown name.
pub(crate) fn run_think<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam, name: &str) -> bool {
    match think_function::<H>(name) {
        Some(think) => {
            think(h, m, p);
            true
        }
        None => false,
    }
}

/// Runs the initial checks, target selection and handler for one decision.
pub(crate) fn execute_ai<H: AiHost>(host: &mut H, monster: &mut AiMonster) -> AiOutcome {
    let mut param = AiParam::default();
    if check_stunned_open_door_and_parent(host, monster, &mut param) {
        return AiOutcome::Done;
    }
    let entry = ai_function_from_table(host, monster, monster.ai.function_id);
    // Use the main handler until a specific one is attached.
    let name = monster.ai.function.unwrap_or(if entry.main.is_empty() { "ThinkIdle" } else { entry.main });
    let Some(think) = think_function::<H>(name) else {
        return AiOutcome::Unported(name);
    };
    // Selects a target using the dispatch entry's strategy.
    match entry.kind {
        TargetKind::Default => {}
        TargetKind::Basic => {
            param.target = get_target_with_wander(host, monster, &mut param);
            if param.target.is_none() {
                return AiOutcome::Done;
            }
        }
        TargetKind::Advanced => param.target = find_best_target(host, monster, &mut param),
        TargetKind::Multilayer => {
            param.target = get_target_hidden(host, monster, &mut param);
            if param.target.is_none() {
                return AiOutcome::Done;
            }
        }
        TargetKind::Hidden => param.target = get_target_hidden(host, monster, &mut param),
    }
    if distance_and_collision_checks(host, monster, &mut param) {
        return AiOutcome::Done;
    }
    host.think_started(monster.id, name);
    think(host, monster, &param);
    AiOutcome::Done
}

/// Handles stun, doors and owner checks before target selection.
pub(super) fn check_stunned_open_door_and_parent<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &mut AiParam) -> bool {
    if h.unit_state(m.id, STATE_STUNNED) {
        plan_next_ai_move(h, m, 3);
        return true;
    }
    if monster_needs_to_open_door(h, m) {
        return true;
    }
    summon_check_owner_alive(h, m)
}

/// Checks whether the monster needs to open a nearby door.
fn monster_needs_to_open_door<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    if m.stats.flags[0] & 8 == 0 || h.path_collision_flags(m.id) & COLLIDE_DOOR == 0 {
        return false;
    }
    match h.nearest_door(m.id, 9) {
        Some(door) if h.object_monster_ok(door) => {
            h.interact(m.id, 2, door);
            plan_next_ai_move(h, m, 5);
            true
        }
        _ => false,
    }
}

/// Checks whether the summon's owner is alive.
fn summon_check_owner_alive<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    if m.ai.owner_guid == NO_OWNER {
        return false;
    }
    if !m.stats.mdt_flag(2) {
        m.ai.owner_guid = NO_OWNER;
        return false;
    }
    let Some(owner) = h.find_unit(m.ai.owner_type, m.ai.owner_guid) else {
        m.ai.owner_guid = NO_OWNER;
        return false;
    };
    if h.is_dead(owner) {
        m.ai.owner_guid = NO_OWNER;
        return false;
    }
    let distance = get_distance(h, m.id, owner);
    if distance <= 1 && m.ai.owner_type == UNIT_PLAYER {
        if h.walk_towards_unit_offset(m.id, Some(owner), 0x13, 1) != 0 {
            return true;
        }
    } else {
        if distance <= 0x14 {
            return false;
        }
        set_path_overrides(h, m, 7, 0, 40);
    }
    walk_random_offset_around_unit(h, m, Some(owner), 0x13);
    true
}

/// Tests whether a boss has a nearby player target.
fn boss_has_close_player_target<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) -> bool {
    let boss = h.check_monster_type(m.id, 8) || h.unit_is_marked_boss(m.id);
    let close_player = (p.distance as u32) < 0x14 && p.target.is_some_and(|t| h.unit_type(t) == UNIT_PLAYER);
    if (m.class_id == 0xFA || boss) && close_player && !m.ai.has(0x10) {
        h.attach_event_sound(m.id, 0x10);
        m.ai.set(0x10);
        plan_next_ai_move(h, m, 0x14);
        return true;
    }
    false
}

/// Checks distance, melee reach and obstacles for the selected target.
pub(super) fn distance_and_collision_checks<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &mut AiParam) -> bool {
    let Some(target) = p.target else {
        return false;
    };
    if boss_has_close_player_target(h, m, p) || check_if_boss_needs_to_teleport(h, m, p) {
        return true;
    }
    if !m.stats.flag(1) || !m.stats.mdt_flag(2) {
        return false;
    }
    let Some(room) = h.room(m.id) else {
        return false;
    };
    let spc_walk = h.level_mon_spc_walk(h.room_level(room));
    if spc_walk == 0 || (p.distance as u32) <= u32::from(spc_walk) {
        return false;
    }
    if h.can_hit_target(m.id, target) {
        return false;
    }
    match h.los_alternative(m.id, target) {
        None => {
            walk_random_offset(h, m, 4);
            true
        }
        Some((unit, distance)) => {
            p.target = Some(unit);
            p.distance = distance;
            false
        }
    }
}

/// Weighted tile distance less the first unit's size.
pub(super) fn get_distance<H: AiHost>(h: &H, unit: UnitId, other: UnitId) -> i32 {
    let (ax, ay) = h.position(unit);
    let (bx, by) = h.position(other);
    let size = h.unit_size_x(unit);
    let dx = (ax.wrapping_sub(bx).wrapping_abs().wrapping_sub(size)).max(0);
    let dy = (ay.wrapping_sub(by).wrapping_abs().wrapping_sub(size)).max(0);
    weighted(dx, dy)
}

/// Weighted distance from a unit to a point.
pub(super) fn collision_distance<H: AiHost>(h: &H, unit: UnitId, x: i32, y: i32) -> u32 {
    let (ux, uy) = h.position(unit);
    weighted(ux.wrapping_sub(x).wrapping_abs(), uy.wrapping_sub(y).wrapping_abs()) as u32
}

pub(super) fn weighted(dx: i32, dy: i32) -> i32 {
    if dx > dy { (dy + dx * 2) / 2 } else { (dx + dy * 2) / 2 }
}

/// Selects a target while allowing wandering.
pub(super) fn get_target_with_wander<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &mut AiParam) -> Option<UnitId> {
    if let Some(target) = find_best_target(h, m, p) {
        return Some(target);
    }
    if is_monster_attacking(h, m) && m.stats.mdt_flag(2) {
        walk_random_offset(h, m, 5);
        return None;
    }
    let pattern = h.collision_pattern(m.id);
    let (x, y) = h.position(m.id);
    if h.block_player(h.room(m.id), x, y, pattern, 0x40) && m.stats.mdt_flag(2) {
        walk_random_offset(h, m, 5);
        return None;
    }
    let delay = match p.distance {
        d if d >= 0x23 => 0x19,
        d if d < 0x19 => 10,
        d => d - 10,
    };
    plan_next_ai_move(h, m, delay);
    None
}

/// Chooses a target based on alignment, visibility and threat.
pub(super) fn find_best_target<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &mut AiParam) -> Option<UnitId> {
    let room = h.room(m.id)?;
    let mut last_active = false;
    let mut use_vision = false;
    let need_los = if m.ai.has(0x40) {
        m.ai.clear(0x40);
        true
    } else if h.room_los_draw(room) {
        false
    } else {
        let mut need = !m.ai.has(0x08);
        // An acquired monster skips the read but still activates its entry on success.
        use_vision = true;
        if let (true, Some(entry)) = (need, &m.vision) {
            last_active = entry.active();
            need = !last_active;
        }
        need
    };

    let mut best: Option<UnitId> = None;
    let mut best_dist: i32;
    let mut nearest_player = 0x7FFF_FFFFu32;
    if let Some((unit, dist)) = super::ai_scan::find_switch_ai_target(h, m, need_los, false) {
        best = Some(unit);
        best_dist = dist;
    } else if h.alignment(m.id) == 0 {
        best_dist = 0x23;
        let radius = m.stats.aidist[usize::from(h.difficulty())];
        if radius != 0 {
            best_dist = i32::from(radius);
        }
        let (ox, oy) = h.position(m.id);
        let visible = |h: &H, unit: UnitId| !need_los || !h.collision_blocks(m.id, unit, 4);
        for table in 0..8 {
            let chain = h.unit_node_chain(table);
            let Some(&head) = chain.first() else { continue };
            assert_eq!(h.unit_type(head), UNIT_PLAYER, "player node table {table} holds a non-player");
            if h.unit_act(head) != m.act {
                continue;
            }
            let Some(head_room) = h.room(head) else { continue };
            if h.room_in_town(head_room) {
                continue;
            }
            let mut dist = collision_distance(h, head, ox, oy);
            nearest_player = nearest_player.min(dist);
            if dist >= 0x37 {
                continue;
            }
            if h.is_dead(head) {
                dist = 0x7FFF_FFFF;
            }
            // After a nearby player, scan the whole chain without repeating act, town or death
            // checks.
            for (i, &unit) in chain.iter().enumerate() {
                if i > 0 {
                    dist = collision_distance(h, unit, ox, oy);
                }
                if dist < best_dist as u32 && visible(h, unit) {
                    best = Some(unit);
                    best_dist = dist as i32;
                }
            }
        }
        for unit in h.unit_node_chain(8) {
            if h.unit_act(unit) == m.act {
                let dist = collision_distance(h, unit, ox, oy);
                if dist < best_dist as u32 && visible(h, unit) {
                    best = Some(unit);
                    best_dist = dist as i32;
                }
            }
        }
        let mut switch: Option<(UnitId, u32)> = None;
        for unit in h.unit_node_chain(9) {
            if h.unit_act(unit) == m.act {
                let dist = collision_distance(h, unit, ox, oy);
                if dist < switch.map_or(0x7FFF_FFFF, |s| s.1) && visible(h, unit) {
                    switch = Some((unit, dist));
                }
            }
        }
        if let Some((unit, dist)) = switch
            && super::ai_scan::validate_switch_target(h, m, &mut best, &mut best_dist, Some(unit), dist as i32)
        {
            best = Some(unit);
            best_dist = dist as i32;
        }
    } else {
        // Threat scan slots in order are best unit, distance, line-of-sight requirement, radius,
        // grid, low-threat unit and its distance.
        let (x, y) = h.position(m.id);
        let room_value = super::ai_scan::room_arg(h, m.id);
        let mut w: super::ai_scan::Scan = [0; 10];
        w[4] = h.call(B::GetGridIndex, &[room_value, x, y]);
        w[1] = 0x7FFF_FFFF;
        w[2] = i32::from(need_los);
        w[6] = 0x7FFF_FFFF;
        w[3] = 0x23;
        super::ai_scan::for_each(h, m, &mut w, None, 5);
        let mut scan_best = super::ai_scan::unit_at(w[0]);
        let mut scan_dist = w[1];
        let low = super::ai_scan::unit_at(w[5]);
        if low.is_some() && super::ai_scan::validate_switch_target(h, m, &mut scan_best, &mut scan_dist, low, w[6]) {
            (best, best_dist) = (low, w[6]);
        } else {
            (best, best_dist) = (scan_best, scan_dist);
        }
    }

    let Some(target) = best else {
        p.engaged = false;
        p.distance = nearest_player as i32;
        return None;
    };
    if h.call(B::StatsGetAlignment, &[m.id as i32]) != 2 {
        m.ai.set(0x08);
        if use_vision && let Some(entry) = &m.vision {
            entry.set_active(!last_active);
        }
    }
    p.engaged = h.in_melee_range(m.id, target);
    p.distance = best_dist;
    Some(target)
}

/// Tests whether a monster is attacking.
pub(super) fn is_monster_attacking<H: AiHost>(h: &H, m: &AiMonster) -> bool {
    matches!(h.ai_state(m.id), 3 | 0x13)
}

pub(super) fn init_mode_change(mode: u32) -> ModeChange {
    ModeChange { mode, target: None, x: 0, y: 0, path_type: None }
}

/// Requests a mode change directed at a unit.
pub(super) fn change_mode_and_target<H: AiHost>(h: &mut H, m: &mut AiMonster, mode: u32, target: Option<UnitId>) -> i32 {
    let change = ModeChange { target, ..init_mode_change(mode) };
    h.transition(m, change, true)
}

/// Schedules the next decision after a delay.
pub(crate) fn plan_next_ai_move<H: AiHost>(h: &mut H, m: &mut AiMonster, frames: i32) {
    let frames = if frames == 0 { 1 } else { frames };
    if m.mode != mode::NEUTRAL {
        let change = ModeChange { target: Some(m.id), ..init_mode_change(mode::NEUTRAL) };
        h.transition(m, change, true);
    }
    h.remove_timers(m.id, EVENT_AI_THINK);
    let frame = h.frame().wrapping_add(frames as u32);
    h.set_event(m.id, EVENT_AI_THINK, frame);
}

/// Applies movement overrides for the next path.
pub(super) fn set_path_overrides<H: AiHost>(h: &mut H, m: &AiMonster, path_type: i32, velocity: i32, steps: u8) {
    assert!(
        (velocity as u32).wrapping_add(0x7E) <= 0xFC,
        "TacticsSetPathOverrides velocity {velocity} out of range"
    );
    let path_type = if path_type == 1 { 7 } else { path_type };
    h.set_path_overrides(m.id, path_type, velocity, steps);
}

/// Starts movement toward a unit or point.
pub(super) fn start_monster_move<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: Option<UnitId>,
    anim_mode: u32,
    x: i32,
    y: i32,
    steps: u8,
    flags: u8,
) -> i32 {
    let mut anim_mode = anim_mode;
    if anim_mode == mode::RUN && h.unit_state(m.id, STATE_DECREPIFY) {
        h.reset_path_overrides(m.id);
        anim_mode = mode::WALK;
    }
    h.set_step_num(m.id, steps);
    let mut change = init_mode_change(anim_mode);
    if target.is_some() {
        change.target = target;
    } else {
        change.x = x;
        change.y = y;
    }
    let mut result = h.transition(m, change, true);
    if result != 0 {
        return result;
    }
    if flags & 4 != 0 {
        h.remove_timers(m.id, EVENT_AI_THINK);
    }
    if flags & 1 != 0 {
        m.ai.set(0x40);
    }
    if flags & 2 != 0 {
        result = 1;
        if m.seed.draw() % 100 < 0x46 {
            walk_random_offset(h, m, 4);
        } else {
            plan_next_ai_move(h, m, 10);
        }
    }
    result
}

/// Picks (along-axis, cross-axis) offsets for the two random walk helpers.
pub(super) fn random_offsets(seed: &mut Seed, radius: u32) -> (i32, i32) {
    let range = radius & 0xFF;
    let (mut x, mut y) = if seed.draw() & 1 != 0 {
        (range as i32, seed.draw_below(range as i32) as i32)
    } else {
        (seed.draw_below(range as i32) as i32, range as i32)
    };
    if seed.draw() & 1 != 0 {
        x = x.wrapping_neg();
    }
    if seed.draw() & 1 != 0 {
        y = y.wrapping_neg();
    }
    (x, y)
}

/// Walks to a random offset.
pub(super) fn walk_random_offset<H: AiHost>(h: &mut H, m: &mut AiMonster, radius: u32) -> i32 {
    let (x, y) = h.position(m.id);
    let (dx, dy) = random_offsets(&mut m.seed, radius);
    start_monster_move(h, m, None, mode::WALK, dx.wrapping_add(x), dy.wrapping_add(y), 1, 0)
}

/// Walks to a random offset around a unit.
pub(super) fn walk_random_offset_around_unit<H: AiHost>(h: &mut H, m: &mut AiMonster, other: Option<UnitId>, radius: u32) -> i32 {
    let Some(other) = other else {
        return walk_random_offset(h, m, 2);
    };
    let (ox, oy) = h.position(other);
    let (dx, dy) = random_offsets(&mut m.seed, radius);
    h.set_step_num(m.id, 1);
    let change = ModeChange { x: ox.wrapping_add(dx), y: oy.wrapping_add(dy), ..init_mode_change(mode::WALK) };
    h.transition(m, change, true)
}

/// Orders a walk toward a unit.
pub(super) fn command_walk_to_unit<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, flags: u8) -> i32 {
    start_monster_move(h, m, target, mode::WALK, 0, 0, 1, flags)
}

pub(super) fn roll100(seed: &mut Seed) -> i32 {
    seed.draw_below(100) as i32
}

/// Attack in melee. Outside melee, zombies charge in the Burial Grounds and can wander elsewhere.
fn zombie<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        let attack = if roll100(&mut m.seed) < m.stats.aip(3, d) { mode::ATTACK1 } else { mode::ATTACK2 };
        change_mode_and_target(h, m, attack, p.target);
        return;
    }
    let charge = is_monster_attacking(h, m)
        || (p.distance < m.stats.aip(1, d) && roll100(&mut m.seed) < m.stats.aip(0, d))
        || h.room(m.id).map(|room| h.room_level(room)) == Some(LEVEL_BURIAL_GROUNDS);
    if charge {
        set_path_overrides(h, m, 0, 100, 0);
        // Orders a direct run toward a unit.
        start_monster_move(h, m, p.target, mode::RUN, 0, 0, 1, 0);
        return;
    }
    walk_random_offset(h, m, 3);
}

/// Check the commanded target before choosing a shot or repositioning.
fn quill_rat<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if let Some(cmd) = h.ai_cmd(m.id) {
        if h.find_unit(cmd[1] as u32, cmd[2] as u32).is_some() {
            change_mode_and_target(h, m, mode::ATTACK2, p.target);
            h.free_ai(m.id);
            return;
        }
        h.free_ai(m.id);
    }
    if p.engaged {
        change_mode_and_target(h, m, mode::ATTACK1, p.target);
        return;
    }
    if is_monster_attacking(h, m) {
        change_mode_and_target(h, m, mode::ATTACK2, p.target);
        return;
    }
    let step = m.stats.aip(3, d);
    // Only the low byte of the packed radius controls the random walk.
    let wander = |h: &mut H, m: &mut AiMonster| {
        walk_random_offset(h, m, if step < 3 { 3 } else { u32::from(step as u8) });
    };
    if p.distance >= m.stats.aip(0, d) {
        wander(h, m);
        return;
    }
    if (m.seed.draw() % 100) as i32 >= m.stats.aip(1, d) {
        if h.walk_towards_unit_offset(m.id, p.target, step as u8, 1) != 0 {
            return;
        }
        if p.distance >= 4 {
            wander(h, m);
            return;
        }
    }
    change_mode_and_target(h, m, mode::ATTACK2, p.target);
}

/// Check nearby rooms for recent deaths before deciding whether to flee or fight.
fn fallen<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let anim_mode = m.mode;
    if anim_mode == mode::DEATH || anim_mode == mode::DEAD {
        return;
    }
    h.remove_timers(m.id, EVENT_AI_THINK);
    let Some(room) = h.room(m.id) else {
        return;
    };
    let (x, y) = h.position(m.id);
    'rooms: for adjacent in h.adjacent_rooms(room) {
        for guid in h.room_last_dead(adjacent) {
            let Some(corpse) = h.find_unit(UNIT_MONSTER, guid) else { continue };
            if h.unit_mode(corpse) != mode::DEATH || collision_distance(h, corpse, x, y) >= 0xF {
                continue;
            }
            m.ai.arg0 = 1;
            h.free_ai(m.id);
            set_path_overrides(h, m, 0, 0x32, 0);
            if h.walk_towards_unit_offset(m.id, p.target, 12, 1) != 0 {
                if m.seed.draw() % 0x14 < 1 {
                    h.attach_event_sound(m.id, 0x11);
                }
                return;
            }
            break 'rooms;
        }
    }

    if anim_mode == mode::NEUTRAL {
        let d = h.difficulty();
        let distance = p.distance;
        let target = p.target;
        match h.ai_cmd(m.id) {
            None => {
                if !p.engaged && is_monster_attacking(h, m) {
                    command_walk_to_unit(h, m, target, 0);
                    return;
                }
                if distance < 0xF
                    && h.ai_owner_unit(m.id) == Some(m.id)
                    && roll100(&mut m.seed) < m.stats.aip(0, d)
                {
                    h.create_minion(m.id, 1);
                    h.create_ai_cmd(m.id, 1);
                    change_mode_and_target(h, m, mode::SKILL2, target);
                    return;
                }
                if p.engaged {
                    if m.ai.arg0 != 0 || roll100(&mut m.seed) < m.stats.aip(2, d) {
                        m.ai.arg0 = 0;
                        let attack =
                            if roll100(&mut m.seed) < m.stats.aip(3, d) { mode::ATTACK1 } else { mode::ATTACK2 };
                        change_mode_and_target(h, m, attack, target);
                    } else if roll100(&mut m.seed) < 0x1E {
                        change_mode_and_target(h, m, mode::SKILL2, target);
                    } else {
                        plan_next_ai_move(h, m, 10);
                    }
                } else if distance > m.stats.aip(1, d) {
                    if roll100(&mut m.seed) < 0x1E {
                        walk_random_offset(h, m, 3);
                    } else {
                        plan_next_ai_move(h, m, 10);
                    }
                } else {
                    command_walk_to_unit(h, m, target, 7);
                }
                return;
            }
            Some(cmd) if cmd[0] == 1 => {
                if p.engaged {
                    if roll100(&mut m.seed) < m.stats.aip(2, d) {
                        let attack =
                            if roll100(&mut m.seed) < m.stats.aip(3, d) { mode::ATTACK1 } else { mode::ATTACK2 };
                        change_mode_and_target(h, m, attack, target);
                    } else {
                        plan_next_ai_move(h, m, 5);
                    }
                } else if command_walk_to_unit(h, m, target, 0) == 0 {
                    h.free_ai(m.id);
                }
                return;
            }
            Some(_) => h.free_ai(m.id),
        }
    }
    plan_next_ai_move(h, m, 10);
}

/// General AI entries and availability of their main handlers.
pub(crate) fn ported_general_rows() -> impl Iterator<Item = (usize, &'static str, bool)> {
    GENERAL_AI.iter().enumerate().map(|(i, e)| (i, e.main, is_ported(e.main)))
}

/// Whether a handler is available by name.
pub(crate) fn is_ported(name: &str) -> bool {
    PORTED_THINK.contains(&name)
        || super::ai_act5::colossal::ENTRIES.iter().any(|entry| entry.main == name)
        || [super::ai_act1::NAMES, super::ai_act2::NAMES, super::ai_act3::NAMES, super::ai_act4::NAMES, super::ai_act5::NAMES, super::ai_act5_minions::NAMES, super::ai_act5_siege::NAMES, super::ai_pet::NAMES, super::ai_hire::NAMES, super::ai_shadow::NAMES, super::ai_npc::NAMES, super::ai_baal::NAMES, super::ai_boss::NAMES, super::ai_special::NAMES, super::ai_uber::NAMES]
            .iter()
            .any(|names| names.contains(&name))
}
