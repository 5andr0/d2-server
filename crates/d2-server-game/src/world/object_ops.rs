//! Object interactions, timers and update links. Dispatch object timers in insertion order after
//! missiles, players and monsters and before items. Interactions check the current target,
//! pending cinematic and cursor before drawing from the object-control seed. Deferred effects use [`ObjectRequest`]
//! in call order. Drop rolls also advance the control seed.
//!
//! Hover text lasts eight frames per character (up to 0xfe characters) plus 0x7d frames. Waypoints
//! use seven 16-bit words after signature 0x102, with waypoint zero enabled initially.

use std::io;

use crate::egress::Halt;
use crate::object_timers::{self, ObjectEffect, ObjectUnit, slot};

use super::portal::{WorldObject, player_sound};
use crate::{
    path::CollisionMap,
    preset_resources::act1_town::moor_border::room_population::ShrineRow,
    quest::a2q4::{ARCANE_SANCTUARY, PALACE_CELLAR_3},
};

/// Waypoint record signature.
pub(crate) const WAYPOINT_SIGNATURE: u16 = 0x102;
/// Level table marker for no waypoint.
pub(crate) const NO_WAYPOINT: u8 = 0xff;
/// The operate functions ([`World::operate_object`]).
pub(crate) mod operate {
    pub(crate) const OPEN_CHEST_SPAWN_MONSTER: u8 = 1;
    pub(crate) const ACTIVATE_SHRINE: u8 = 2;
    pub(crate) const OPEN_CHEST_NO_MONSTER: u8 = 3;
    pub(crate) const OPEN_SPARKLY_CHEST: u8 = 4;
    pub(crate) const OPEN_TRAP_CHEST_KICK: u8 = 5;
    pub(crate) const READ_TOWER_TOME: u8 = 6;
    pub(crate) const DETONATE_BARREL: u8 = 7;
    pub(crate) const TOGGLE_DOOR: u8 = 8;
    pub(crate) const CAIRN_STONE: u8 = 9;
    pub(crate) const CAIN_GIBBET: u8 = 10;
    pub(crate) const FUNCTION_11: u8 = 11;
    pub(crate) const INIFUSS_TREE: u8 = 12;
    pub(crate) const ACTIVATE_SIMPLE: u8 = 13;
    pub(crate) const OPEN_CONTAINER: u8 = 14;
    pub(crate) const PORTAL: u8 = 15;
    pub(crate) const USE_STAIRWAY: u8 = 16;
    pub(crate) const USE_OBELISK: u8 = 17;
    pub(crate) const OPEN_SECRET_DOOR: u8 = 18;
    pub(crate) const SPAWN_ARMOR_DROP: u8 = 19;
    pub(crate) const SPAWN_WEAPON_DROP: u8 = 20;
    pub(crate) const USE_MALUS: u8 = 21;
    pub(crate) const HEALING_WELL: u8 = 22;
    pub(crate) const WAYPOINT: u8 = 23;
    pub(crate) const TAINTED_SUN_ALTAR: u8 = 24;
    pub(crate) const HORADRIC_ORIFICE: u8 = 25;
    pub(crate) const SEARCH_BOOKSHELF: u8 = 26;
    pub(crate) const USE_TELEPORT_PAD: u8 = 27;
    pub(crate) const LAM_ESEN_TOME: u8 = 28;
    pub(crate) const OPEN_SLIME_DOOR: u8 = 29;
    pub(crate) const EXPLODING_TRAP: u8 = 30;
    pub(crate) const GIDBINN: u8 = 31;
    pub(crate) const OPEN_STASH: u8 = 32;
    pub(crate) const SPAWN_REWARD_ITEM: u8 = 33;
    pub(crate) const ARCANE_SANCTUARY_PORTAL: u8 = 34;
    pub(crate) const CUBE_CHEST: u8 = 39;
    pub(crate) const SCROLL_CHEST: u8 = 40;
    pub(crate) const STAFF_CHEST: u8 = 41;
    pub(crate) const HORAZONS_JOURNAL: u8 = 42;
    pub(crate) const ACTIVATE_PORTAL_OBJECT: u8 = 43;
    pub(crate) const SEWER_STAIRS: u8 = 44;
    pub(crate) const SEWER_LEVER: u8 = 45;
    pub(crate) const PORTAL_TO_ACT4: u8 = 46;
    pub(crate) const USE_WAYGATE: u8 = 47;
    pub(crate) const OPEN_UNLOCKED_CHEST: u8 = 48;
    pub(crate) const HELLFORGE: u8 = 49;
    pub(crate) const USE_STAIR_ALIAS: u8 = 50;
    pub(crate) const TIMED_DESTRUCTIBLE: u8 = 51;
    pub(crate) const DIABLO_SEAL_KILL_CHAOS: u8 = 52;
    pub(crate) const COMPELLING_ORB: u8 = 53;
    pub(crate) const DIABLO_SEAL_GLOW_1: u8 = 54;
    pub(crate) const DIABLO_SEAL_GLOW_2: u8 = 55;
    pub(crate) const DIABLO_SEAL_GLOW_3: u8 = 56;
    pub(crate) const KHALIM_HEART_CHEST: u8 = 57;
    pub(crate) const KHALIM_EYE_CHEST: u8 = 58;
    pub(crate) const KHALIM_BRAIN_CHEST: u8 = 59;
    pub(crate) const OPEN_TIMED_DOOR: u8 = 61;
    pub(crate) const ANCIENTS_SOUND_1: u8 = 62;
    pub(crate) const ANCIENTS_SOUND_2: u8 = 63;
    pub(crate) const ANCIENTS_SOUND_3: u8 = 64;
    pub(crate) const ANCIENTS_ALTAR: u8 = 65;
    pub(crate) const WORLDSTONE_PORTAL: u8 = 66;
    pub(crate) const RESCUE_ANYA: u8 = 67;
    pub(crate) const OPEN_BOSS_CHEST: u8 = 68;
    pub(crate) const ANCIENTS_STATE_QUERY: u8 = 69;
    pub(crate) const WORLDSTONE_LEVEL: u8 = 70;
    pub(crate) const WORLDSTONE_STAIR: u8 = 71;
    pub(crate) const TYRAEL_END_PORTAL: u8 = 72;
    pub(crate) const PANDEMONIUM_GATE: u8 = 73;
    pub(crate) const COLOSSAL_ALTAR: u8 = 74;
}
/// Sound events queued during interaction.
pub(crate) const SOUND_LOCKED: u8 = 0x16;
/// The player unlocked the chest with a key or as an Assassin.
pub(crate) const SOUND_UNLOCKED: u8 = 0x0b;
/// A trap callback was armed.
pub(crate) const SOUND_TRAP: u8 = 0xd;
/// Classes excluded from interaction.
const SKIPPED_CLASSES: [i32; 3] = [0x79, 0x7a, 0x16];
/// Stash class and special chest class that skips the ordinary drop roll.
const STASH_CLASS: i32 = 0x10b;
const NO_DROP_DRAW_CLASS: i32 = 0x18d;
/// The Assassin opens locked chests without a key.
const ASSASSIN: u8 = 6;
/// Neutral barrels of class 0xb chain within collision distance 2.
pub(crate) const BARREL_CLASS: i32 = 0xb;
pub(crate) const BARREL_CHAIN_DISTANCE: i32 = 2;
/// Collision masks checked before closing a door.
const DOOR_CLOSE_MASK: u16 = 0x8180;
const DOOR_BLOCKED_MASK: u16 = 0x8000;
/// Minimum interval between door toggles.
const DOOR_DEBOUNCE_MS: u32 = 500;
/// Frames per minute of shrine reset time.
const FRAMES_PER_MINUTE: u32 = 0x4b0;
/// Shrine hover event and base string ID.
const SHRINE_TEXT_DELAY: u32 = 300;
const SHRINE_STRING_BASE: u32 = 0xe63;
/// Trap callback delay and table size.
const CALLBACK_DELAY: u32 = 0x23;
const CALLBACK_COUNT: u8 = 10;
/// Fallback when no monster in the region matches a trap family.
pub(crate) const TRAP_DEFAULT_MONSTER: i32 = 0xea;
/// Tower Cellar level 5.
const LEVEL_TOWER_CELLAR_5: i32 = 25;
/// Companion chest classes.
const COMPANION_CHEST_A: i32 = 0xa2;
const COMPANION_CHEST_B: i32 = 0xa0;
/// Random trap monsters enter Skill1 mode.
pub(crate) const MONSTER_MODE_SKILL1: i32 = 8;
/// First five-class trap family outside Act II.
const TRAP_ZOMBIE: i32 = 5;
/// First five-class trap family in Act II.
const TRAP_ACT2_FIRST: i32 = 0x60;
/// Four-class trap families shared across acts.
const TRAP_ACT_MONSTERS: [i32; 6] = [0, 0xaa, 0x112, 0x17b, 0x17f, 0x183];
/// Operation table size. An out-of-range index halts dispatch.
const OPERATE_TABLE_SIZE: u8 = 0x65;
/// The sound the obelisk plays on a player without a gem.
const SOUND_NO_GEM: u8 = 0x13;
/// Footprint size for the teleport destination search.
pub(crate) const PAD_WARP_SIZE: i32 = 3;
/// Portal classes for Duriel's Lair and destinations stored in the shrine byte.
const DURIEL_PORTAL_CLASS: i32 = 100;
const LEVEL_PORTAL_CLASS: i32 = 0x179;
const LEVEL_DURIELS_LAIR: i32 = 73;
/// Spawn type for travel from the cellar.
const ARCANE_SPAWN_TYPE: i32 = 0xb;

/// One scheduled object event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ObjectEvent {
    pub(crate) guid: u32,
    pub(crate) kind: u8,
    pub(crate) at: u32,
}

/// Deferred effects in interaction order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ObjectRequest {
    /// Roll chest drops for the client the requested number of times. Quality -1 leaves quality
    /// unset. Magic retries allow ten extra rolls.
    ChestDrops { guid: u32, client: Option<usize>, count: u32, quality: i32, retry_magic: bool },
    /// Class 0x18d selects a branch with a roll modulo 10,000. Below 200, 600 or 0x4b0, try unique,
    /// set or rare quality respectively, retrying once for magic or better. Below 0xc80, try for
    /// three magic items in ten rolls. Below 0x1838, try for two in ten, roll once with unspecified
    /// quality if there were no failures and drop up to seven gold piles less failures. The
    /// fallback tries for one magic item in ten rolls, then four unspecified rolls less failures,
    /// five gold piles and two each of healing and mana potions.
    SparklyChestDrops { guid: u32, client: Option<usize>, roll: u32 },
    /// Drop a normal-quality item with the object's reward code.
    RewardItem { guid: u32, code: u32 },
    /// Wirt's body enters mode 1 and schedules events 1 and 7 (the latter at +10) only after a
    /// successful drop.
    SpawnRewardItem { guid: u32, code: u32 },
    /// Roll armor using the stand's room level and seed.
    ArmorDrop { guid: u32 },
    /// Roll a weapon using the rack's room level and seed.
    WeaponDrop { guid: u32 },
    /// Place a random grid item at the requested room position.
    GridItem { room: usize, pos: [i32; 2] },
    /// Apply the shrine effect to the player, defaulting to refill.
    ShrineEffect { guid: u32, client: usize, shrine: u8, row: ShrineRow },
    /// Finish a barrel blast in room order. Attack living units within radius 3 and chain neutral
    /// barrels within collision distance 2 before clearing collision and scheduling event 1.
    BarrelBlast { guid: u32 },
    /// An exploding trap deals separate physical and fire counterattacks.
    TrapCounterAttack { guid: u32, client: usize },
    /// An unlocked chest enters mode 5 only if its single roll drops an item.
    UnlockedChestDrop { guid: u32, client: usize },
    /// Roll once for a neutral monster chest (1) or boss chest (68). An item drop triggers
    /// [`World::finish_monster_chest`].
    MonsterChest { guid: u32, client: usize, boss: bool },
    /// Rebuild book and scroll counts after opening the stash.
    RebuildBookQuantities { client: usize },
    /// Route a quest object interaction through `crate::quest`.
    QuestOperate { guid: u32, client: usize, operate_fn: u8 },
    /// Deferred timer callbacks cover traps, proximity, chest type, quest activation, day and
    /// night, death, loot and red portals.
    Event { guid: u32, kind: u8 },
}

/// The player side of an operate.
pub(crate) struct OperateContext<'c> {
    pub(crate) client: usize,
    pub(crate) player_guid: u32,
    /// Player class ID.
    pub(crate) player_class: u8,
    /// Item on the cursor.
    pub(crate) hand_item: bool,
    /// Inventory interaction or pending cinematic. The cursor is checked separately.
    pub(crate) trade_busy: bool,
    /// Whether the player is in town.
    pub(crate) in_town: bool,
    /// Current tick in milliseconds.
    pub(crate) tick: u32,
    /// Whether the player's inventory contains a gem.
    pub(crate) has_gem: bool,
    /// Return true if a key was consumed.
    pub(crate) consume_key: &'c mut dyn FnMut() -> bool,
    /// Return true if the well restored a stat or cured a condition.
    pub(crate) apply_well_healing: &'c mut dyn FnMut(WellHealing) -> bool,
}

/// Restore `Parm[1] * max >> 8` up to the maximum. Bits 1 and 0 of `Parm[3]` enable life and mana
/// respectively. Stamina always qualifies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WellHealing {
    pub(crate) percent: i32,
    pub(crate) flags: i32,
}

/// What an operate did for the operating player.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct OperateOutcome {
    /// Return value of the operation.
    pub(crate) result: bool,
    /// `OperateFn` 15: the caller runs the portal operate ([`World::operate_portal`]).
    pub(crate) portal: bool,
    /// Sounds queued for the attacker in call order.
    pub(crate) sounds: Vec<u8>,
    /// Direct packets to the operating client in call order.
    pub(crate) packets: Vec<Vec<u8>>,
    /// What the host does with the operating player next.
    pub(crate) player_move: Option<PlayerMove>,
    /// Target the trap chest and start the player's kick.
    pub(crate) kick: Option<u32>,
}

/// The player moves an operate asks the host for, run after the operate returns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlayerMove {
    /// Take the selected stairs.
    TakeStairs { warp: u32 },
    /// Search the target room alone for a size-three footprint with mask 0x1c09. Stop if placement
    /// or relocation fails. Otherwise reveal the room (0x07) and queue a teleport update.
    WarpToObject { room: usize, position: [i32; 2] },
    /// After setting portal flags, find a type-0 spawn and a free player-sized footprint with mask
    /// 0x1c09. Missing spawns and failed relocations halt the operation.
    SpawnInLevel { level: i32 },
    /// Travel through the active Arcane Sanctuary portal, then update the source level's quest
    /// state.
    ArcanePortal { level: i32, spawn_type: i32, from_level: i32 },
}

/// Destination after waypoint validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WaypointTravel {
    pub(crate) level: i32,
    /// Use spawn type 0xd for towns and special destinations, otherwise 0.
    pub(crate) spawn_kind: i32,
}

/// Towns and special destinations use 0xd, including the Canyon of the Magi, Arcane Sanctuary and
/// the four Pandemonium destinations.
const WAYPOINT_KIND_D_LEVELS: [i32; 11] = [1, 40, 75, 103, 109, 46, 74, 133, 134, 135, 136];

impl WorldObject {
    fn timer_unit(&self) -> ObjectUnit {
        ObjectUnit { class_id: self.class, mode: i32::from(self.mode), shrine_id: self.shrine, activating_player_guid: self.activating }
    }

    fn timer_row(&self) -> object_timers::ObjectRow {
        object_timers::ObjectRow {
            operating_frame_count: self.shape.frame_cnt[1],
            has_opened_mode: self.shape.modes[2] != 0,
            opened_collision: self.shape.has_collision[2] != 0,
            parm0: self.shape.parm[0],
            shrine: self.shape.sub_class & 1 != 0,
        }
    }
}

/// Initialize the signature and enable waypoint 0 in the Rogue Encampment.
pub(crate) fn new_waypoints() -> [u16; 8] {
    let mut words = [0; 8];
    words[0] = WAYPOINT_SIGNATURE;
    words[1] = 1;
    words
}

/// Set the waypoint's bit in the player's record.
pub(crate) fn enable_waypoint(words: &mut [u16; 8], id: u8) {
    if id < 0x70 {
        words[1 + usize::from(id / 16)] |= 1 << (id % 16);
    }
}

/// Test the waypoint's bit in the player's record.
pub(crate) fn check_waypoint(words: &[u16; 8], id: u8) -> bool {
    id < 0x70 && words[1 + usize::from(id / 16)] & (1 << (id % 16)) != 0
}

/// Packet 0x63 contains the object GUID, record signature and seven waypoint words.
pub(crate) fn waypoint_list_packet(object: u32, words: &[u16; 8]) -> Vec<u8> {
    let mut packet = vec![0x63];
    packet.extend_from_slice(&object.to_le_bytes());
    for word in words {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet
}

impl World<'_> {
    /// Schedule events in insertion order. Deadlines at or before the current frame fire next
    /// frame.
    pub(crate) fn set_object_event(&mut self, guid: u32, kind: u8, at: u32) {
        let at = if at <= self.frame { self.frame.wrapping_add(1) } else { at };
        self.object_events.push(ObjectEvent { guid, kind, at });
    }

    /// Cancel all timers for a freed object.
    pub(crate) fn drop_object_events(&mut self, guid: u32) {
        self.object_events.retain(|event| event.guid != guid);
        self.object_links.retain(|&linked| linked != guid);
    }

    /// Schedule initialization events relative to the frame the object goes live.
    pub(crate) fn adopt_object(&mut self, mut object: WorldObject, unit: usize) {
        #[cfg(test)]
        if let Some(patch) = self.object_patch {
            patch(&mut object);
        }
        object.shrine_code = self.population.shrine_row(object.shrine).map_or(0, |row| row.code);
        let guid = object.guid;
        let events = self.population.units[unit].object.as_ref().map(|state| state.events.clone()).unwrap_or_default();
        self.objects.push(object);
        for (kind, delay) in events {
            self.set_object_event(guid, kind, self.frame.wrapping_add(delay));
        }
    }

    /// Link once per frame and accumulate flags on the object.
    pub(crate) fn link_object_update(&mut self, guid: u32) {
        if !self.object_links.contains(&guid) {
            self.object_links.push(guid);
        }
    }

    /// Link the object and request an update for the new mode.
    pub(crate) fn change_object_mode(&mut self, guid: u32, mode: u8) {
        if let Some(object) = self.object_mut(guid) {
            object.change_mode(mode);
            self.link_object_update(guid);
        }
    }

    /// Send the sound to all clients in the room with the object's update.
    pub(crate) fn attach_object_sound(&mut self, guid: u32, event: u8) {
        if let Some(object) = self.object_mut(guid) {
            object.sound = Some(u16::from(event));
            self.link_object_update(guid);
        }
    }

    /// Clear the footprint at the current position even if no collision stamp was placed.
    pub(crate) fn remove_object_collision(&mut self, map: &mut CollisionMap, guid: u32) {
        let Some(object) = self.object_mut(guid) else { return };
        object.take_stamp();
        let [sx, sy] = object.shape.size;
        map.remove_vector(Some(object.room), object.position[0], object.position[1], sx.max(0) as u32, sy.max(0) as u32, object.shape.collision_type);
    }

    /// Stamp the object's collision regardless of mode when both dimensions are nonzero.
    fn block_object_collision(&mut self, map: &mut CollisionMap, guid: u32) {
        let Some(object) = self.object_mut(guid) else { return };
        let room = object.room;
        let [sx, sy] = object.shape.size;
        if sx <= 0 || sy <= 0 {
            return;
        }
        let stamp = (object.position[0], object.position[1], sx as u32, sy as u32, object.shape.collision_type);
        object.stamp = Some(stamp);
        map.add_vector(Some(room), stamp.0, stamp.1, stamp.2, stamp.3, stamp.4);
    }

    /// Return updates in link order and clear the object's update flags.
    pub(crate) fn take_object_updates(&mut self) -> Vec<(u32, usize, Vec<Vec<u8>>)> {
        let links = std::mem::take(&mut self.object_links);
        let mut out = Vec::new();
        for guid in links {
            let Some(object) = self.object_mut(guid) else { continue };
            let packets = object.flag_packets();
            object.assign_on_update = false;
            object.do_update = false;
            object.has_text = false;
            object.sound = None;
            if !packets.is_empty() {
                out.push((guid, object.room, packets));
            }
        }
        out
    }

    /// Record the object the client is interacting with.
    pub(crate) fn interact_info(&self, client: usize) -> Option<u32> {
        self.interact.get(client).copied().flatten()
    }

    /// Clear the current interaction.
    pub(crate) fn clear_interact_info(&mut self, client: usize) {
        if let Some(entry) = self.interact.get_mut(client) {
            *entry = None;
        }
    }

    /// The player's waypoint record of the game's difficulty.
    pub(crate) fn waypoints(&self, client: usize) -> Option<&[u16; 8]> {
        self.waypoints.get(client)
    }

    /// Restore the client's saved waypoints.
    pub(crate) fn set_waypoints(&mut self, client: usize, words: [u16; 8]) {
        if client >= self.waypoints.len() {
            self.waypoints.resize(client + 1, new_waypoints());
        }
        self.waypoints[client] = words;
    }

    /// Look up a level's waypoint ID.
    pub(crate) fn waypoint_id(&self, level: i32) -> Option<u8> {
        usize::try_from(level).ok().and_then(|level| self.waypoint_ids.get(level)).copied().filter(|&id| id != NO_WAYPOINT)
    }

    /// Operate the specified object for the requesting player.
    pub(crate) fn operate_object(&mut self, map: &mut CollisionMap, guid: u32, context: &mut OperateContext<'_>) -> io::Result<OperateOutcome> {
        let mut outcome = OperateOutcome::default();
        let Some(object) = self.object(guid) else { return Ok(outcome) };
        let class = object.class;
        if self.interact_info(context.client).is_some() || context.trade_busy || (context.hand_item && class != STASH_CLASS) {
            return Ok(outcome);
        }
        if object.shape.operate >= OPERATE_TABLE_SIZE {
            let fn_id = object.shape.operate;
            return Err(io::Error::other(format!("InteractWithObject: operate function {fn_id} of class {class} past the table (halt 0xcf8)")));
        }
        if SKIPPED_CLASSES.contains(&class) {
            return Ok(outcome);
        }
        match object.shape.operate {
            0 => {}
            operate::COLOSSAL_ALTAR => outcome.result = self.operate_colossal_altar(guid),
            operate::PORTAL => outcome.portal = true,
            operate::ACTIVATE_SHRINE => outcome.result = self.activate_shrine(guid, context),
            operate::OPEN_CHEST_NO_MONSTER => outcome.result = self.open_chest_no_monster(map, guid, context),
            operate::OPEN_SPARKLY_CHEST => outcome.result = self.open_sparkly_chest(guid, context, &mut outcome),
            operate::DETONATE_BARREL => outcome.result = self.detonate_barrel(guid),
            operate::TOGGLE_DOOR => outcome.result = self.toggle_door(map, guid, context, &mut outcome),
            operate::FUNCTION_11 => outcome.result = self.operate_function_11(guid),
            operate::ACTIVATE_SIMPLE => outcome.result = self.activate_simple(guid),
            operate::OPEN_CONTAINER => outcome.result = self.open_container(map, guid, context),
            operate::OPEN_SECRET_DOOR => outcome.result = self.open_secret_door(map, guid),
            operate::SPAWN_ARMOR_DROP => outcome.result = self.spawn_armor_drop(guid),
            operate::SPAWN_WEAPON_DROP => outcome.result = self.spawn_weapon_drop(guid),
            operate::HEALING_WELL => outcome.result = self.activate_healing_well(guid, context, &mut outcome),
            operate::WAYPOINT => outcome.result = self.activate_waypoint(guid, context, &mut outcome),
            operate::SEARCH_BOOKSHELF => outcome.result = self.search_bookshelf(guid),
            operate::EXPLODING_TRAP => outcome.result = self.exploding_trap(guid, context),
            operate::OPEN_STASH => outcome.result = self.open_stash(guid, context, &mut outcome),
            operate::SPAWN_REWARD_ITEM => outcome.result = self.spawn_reward_item(guid),
            operate::OPEN_UNLOCKED_CHEST => outcome.result = self.open_unlocked_chest(guid, context),
            operate::TIMED_DESTRUCTIBLE => outcome.result = self.timed_destructible(map, guid, context),
            operate::OPEN_TIMED_DOOR => outcome.result = self.open_timed_door(map, guid, context),
            operate::OPEN_CHEST_SPAWN_MONSTER => outcome.result = self.open_monster_chest(guid, context, false),
            operate::OPEN_BOSS_CHEST => outcome.result = self.open_monster_chest(guid, context, true),
            operate::OPEN_TRAP_CHEST_KICK => outcome.result = self.open_trap_chest_kick(map, guid, context, &mut outcome)?,
            operate::USE_STAIRWAY => outcome.result = self.use_stairway(guid, &mut outcome)?,
            operate::USE_OBELISK => outcome.result = self.use_obelisk(guid, context, &mut outcome),
            operate::USE_TELEPORT_PAD => outcome.result = self.use_teleport_pad(guid, &mut outcome),
            operate::OPEN_SLIME_DOOR => outcome.result = self.open_slime_door(map, guid),
            operate::ARCANE_SANCTUARY_PORTAL => outcome.result = self.arcane_sanctuary_portal(guid, &mut outcome),
            operate::ACTIVATE_PORTAL_OBJECT => outcome.result = self.activate_portal_object(guid, &mut outcome)?,
            operate::PORTAL_TO_ACT4 => outcome.result = self.portal_to_act4(guid, context),
            operate::USE_WAYGATE => outcome.result = self.use_waygate(guid, &mut outcome),
            operate::USE_STAIR_ALIAS => outcome.result = self.use_stair_alias(guid, &mut outcome),
            fn_id @ (operate::READ_TOWER_TOME
            | operate::CAIRN_STONE
            | operate::CAIN_GIBBET
            | operate::INIFUSS_TREE
            | operate::USE_MALUS
            | operate::TAINTED_SUN_ALTAR
            | operate::HORADRIC_ORIFICE
            | operate::LAM_ESEN_TOME
            | operate::GIDBINN
            | operate::CUBE_CHEST
            | operate::SCROLL_CHEST
            | operate::STAFF_CHEST
            | operate::HORAZONS_JOURNAL
            | operate::SEWER_STAIRS
            | operate::SEWER_LEVER
            | operate::HELLFORGE
            | operate::DIABLO_SEAL_KILL_CHAOS
            | operate::COMPELLING_ORB
            | operate::DIABLO_SEAL_GLOW_1
            | operate::DIABLO_SEAL_GLOW_2
            | operate::DIABLO_SEAL_GLOW_3
            | operate::KHALIM_HEART_CHEST
            | operate::KHALIM_EYE_CHEST
            | operate::KHALIM_BRAIN_CHEST
            | operate::ANCIENTS_SOUND_1
            | operate::ANCIENTS_SOUND_2
            | operate::ANCIENTS_SOUND_3
            | operate::ANCIENTS_ALTAR
            | operate::WORLDSTONE_PORTAL
            | operate::RESCUE_ANYA
            | operate::ANCIENTS_STATE_QUERY
            | operate::WORLDSTONE_LEVEL
            | operate::WORLDSTONE_STAIR
            | operate::TYRAEL_END_PORTAL
            | operate::PANDEMONIUM_GATE) => {
                self.object_requests.push(ObjectRequest::QuestOperate { guid, client: context.client, operate_fn: fn_id });
                outcome.result = true;
            }
            // The table's empty entries: nothing, 0.
            _ => {}
        }
        Ok(outcome)
    }

    /// Summit animations run at their own speeds. A missing statue stops the
    /// operation without undoing any wakes already scheduled by this click.
    fn operate_colossal_altar(&mut self, guid: u32) -> bool {
        let Some(altar) = self.object(guid) else { return false };
        if self.population.colossal.altar != Some(guid) || altar.mode != 0 || !altar.targetable {
            return false;
        }
        let open = altar.shape.animation_frames(1);
        for (index, statue) in self.population.colossal.statues.into_iter().enumerate() {
            let Some(statue) = statue.and_then(|id| self.object(id)) else { return false };
            let at = self.frame.wrapping_add(statue.shape.animation_frames(3));
            let id = statue.guid;
            self.population.colossal.modes[index] = 3;
            self.population.colossal.wake_at[index].get_or_insert(at);
            self.change_colossal_mode(id, 3);
            self.set_object_event(id, slot::QUEST_ACTIVATION, at);
        }
        self.population.colossal.used = true;
        self.change_colossal_mode(guid, 1);
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(open));
        true
    }

    pub(super) fn change_colossal_mode(&mut self, guid: u32, mode: u8) {
        if let Some(object) = self.object_mut(guid) {
            object.targetable = object.shape.selectable[usize::from(mode)] != 0;
            object.change_mode(mode);
            self.link_object_update(guid);
        }
    }

    /// Apply the shrine interaction and schedule its effects.
    fn activate_shrine(&mut self, guid: u32, context: &OperateContext<'_>) -> bool {
        let frame = self.frame;
        let Some(object) = self.object_mut(guid) else { return false };
        if object.activating != 0 || object.mode != 0 {
            return false;
        }
        object.activating = context.player_guid.wrapping_add(1);
        object.do_update = true;
        object.change_mode(1);
        // Replace the previous hover text with the decimal string ID at shrine index + 0xe63.
        let text = (u32::from(object.shrine) + SHRINE_STRING_BASE).to_string().into_bytes();
        let expire = frame.wrapping_add(text.len().min(0xfe) as u32 * 8 + 0x7d);
        object.hover = Some((text, expire));
        object.has_text = true;
        let shrine = object.shrine;
        let ends_operating = object.shape.cycle_anim[1] == 0 && object.shape.modes[2] != 0;
        let operating_end = object.shape.mode_end(1);
        self.link_object_update(guid);
        self.set_object_event(guid, slot::HOVER_TEXT_EXPIRY, frame.wrapping_add(SHRINE_TEXT_DELAY));
        let row = self.population.shrine_row(shrine).unwrap_or_default();
        self.object_requests.push(ObjectRequest::ShrineEffect { guid, client: context.client, shrine, row });
        if row.reset_minutes != 0 {
            self.set_object_event(guid, slot::DEACTIVATE_SHRINE, u32::from(row.reset_minutes) * FRAMES_PER_MINUTE + 1 + frame);
        }
        // The shrine handlers leave the mode alone here; the test is against Operating (1).
        if self.object(guid).is_some_and(|object| object.mode == 1) && ends_operating {
            self.set_object_event(guid, slot::OPEN, frame.wrapping_add(operating_end));
        }
        true
    }

    /// Callbacks 1..=9 queue event 4 after 0x23 frames and attach the trap sound. Callbacks 8 and 9
    /// first check the level's trap class. Missing monster regions leave only the event request.
    fn operate_callback(&mut self, guid: u32, id: u8) {
        if id == 0 || id >= CALLBACK_COUNT {
            return;
        }
        // Random monster callbacks 8 and 9 skip the default class 0xea in Act I (levels below 40).
        if id >= 8 {
            let Some(room) = self.object(guid).map(|object| object.room) else { return };
            let level = self.rooms[room].level;
            match self.trap_monster_class(level) {
                Some(TRAP_DEFAULT_MONSTER) if level < 40 => return,
                Some(_) => {}
                None => {
                    self.object_requests.push(ObjectRequest::Event { guid, kind: slot::CHEST_TYPE });
                    return;
                }
            }
        }
        self.set_object_event(guid, slot::CHEST_TYPE, self.frame.wrapping_add(CALLBACK_DELAY));
        self.attach_object_sound(guid, SOUND_TRAP);
    }

    /// Event 4 uses the low seven bits of the shrine byte. Redirect type 8 from level 0x4b and
    /// types 1, 3 and 4 below 0x28 to callback 2, except type 3 in Tower Cellar 5. Callbacks 1–4
    /// and 6 spawn siege monsters, 5 and 7 create companion chests, and 8 and 9 spawn trap
    /// monsters.
    fn dispatch_chest_type(&mut self, map: &mut CollisionMap, guid: u32) {
        let Some((room, chest)) = self.object(guid).map(|object| (object.room, object.shrine & 0x7f)) else { return };
        let level = self.rooms[room].level;
        // Type 0 has no callback and never arms a timer.
        if chest == 0 || chest >= CALLBACK_COUNT {
            return;
        }
        let callback = match chest {
            8 if level >= 0x4b => 2,
            3 if level < 0x28 && level != LEVEL_TOWER_CELLAR_5 => 2,
            1 | 4 if level < 0x28 => 2,
            other => other,
        };
        let result = match callback {
            1 => self.spawn_monster_at_object(map, guid, 0x14a),
            2 | 6 => self.spawn_monster_at_object(map, guid, 0x146),
            3 => self.spawn_monster_at_object(map, guid, 0x149),
            4 => self.spawn_monster_at_object(map, guid, 0x171),
            5 | 7 => self.spawn_companion_chests(map, guid),
            _ => match self.trap_monster_class(level) {
                Some(class) => self.spawn_trap_monsters(map, guid, class),
                None => Err(io::Error::other("no monster region")),
            },
        };
        if result.is_err() {
            self.object_requests.push(ObjectRequest::Event { guid, kind: slot::CHEST_TYPE });
        }
    }

    /// Create sparkly chest 0xa2 with flag 2, then 0xa0 one subtile right if still in the room.
    fn spawn_companion_chests(&mut self, map: &mut CollisionMap, guid: u32) -> io::Result<()> {
        let Some((room, [x, y])) = self.object(guid).map(|object| (object.room, object.position)) else { return Ok(()) };
        let (origin, size) = (self.rooms[room].origin[0] * 5, self.rooms[room].size[0] * 5);
        for (class, at) in [(COMPANION_CHEST_A, x), (COMPANION_CHEST_B, x + 1)] {
            if at != x && !(origin..origin + size).contains(&at) {
                break;
            }
            let chest = self.create_object(map, class, [at, y], room, 1)?;
            let object = self.object_mut(chest).expect("new companion chest");
            object.spark = 2;
            object.assign_on_update = true;
            self.link_object_update(chest);
        }
        Ok(())
    }

    /// Cache the first matching trap family in region order. The first family spans five classes
    /// from 0x60 in Act II or 5 elsewhere. Shared families span four classes each. Default to 0xea
    /// and return `None` if the region is unavailable.
    pub(crate) fn trap_monster_class(&mut self, level: i32) -> Option<i32> {
        if let Some(&class) = self.trap_monsters.get(&level) {
            return Some(class);
        }
        let region = if level == self.town_level {
            &self.population.town_region
        } else {
            &self.population.wild.iter().find(|wild| wild.id == level)?.region
        };
        let first = if crate::quest::act_of_level(level) == 1 { TRAP_ACT2_FIRST } else { TRAP_ZOMBIE };
        let mut class = TRAP_DEFAULT_MONSTER;
        'fields: for field in region.fields.iter().take(region.counter) {
            let id = i32::from(field.class as i16);
            if (first..first + 5).contains(&id) {
                class = first;
                break;
            }
            for base in TRAP_ACT_MONSTERS {
                if (base..base + 4).contains(&id) {
                    class = base;
                    break 'fields;
                }
            }
        }
        self.trap_monsters.insert(level, class);
        Some(class)
    }

    /// Open a chest without spawning a monster.
    fn open_chest_no_monster(&mut self, map: &mut CollisionMap, guid: u32, context: &OperateContext<'_>) -> bool {
        let Some(object) = self.object(guid) else { return true };
        if object.mode != 0 {
            return true;
        }
        let (end, keeps_collision, byte) = (object.shape.mode_end(1), object.shape.has_collision[1] != 0, object.shrine);
        self.change_object_mode(guid, 1);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        if self.population.control_seed().draw() % 100 <= 0x14 {
            self.object_requests.push(ObjectRequest::ChestDrops { guid, client: Some(context.client), count: 1, quality: -1, retry_magic: false });
        }
        if !keeps_collision {
            self.remove_object_collision(map, guid);
        }
        self.operate_callback(guid, byte & 0x7f);
        true
    }

    /// Open a container.
    fn open_container(&mut self, map: &mut CollisionMap, guid: u32, context: &OperateContext<'_>) -> bool {
        let Some(object) = self.object(guid) else { return true };
        if object.mode != 0 {
            return true;
        }
        let (end, keeps_collision, byte) = (object.shape.mode_end(1), object.shape.has_collision[1] != 0, object.shrine);
        self.object_requests.push(ObjectRequest::ChestDrops { guid, client: Some(context.client), count: 1, quality: -1, retry_magic: false });
        self.change_object_mode(guid, 1);
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        if !keeps_collision {
            self.remove_object_collision(map, guid);
        }
        self.operate_callback(guid, byte & 0x7f);
        true
    }

    /// A neutral armor stand drops level-appropriate armor, opens and becomes untargetable.
    fn spawn_armor_drop(&mut self, guid: u32) -> bool {
        if self.object(guid).is_some_and(|object| object.mode == 0) {
            self.object_requests.push(ObjectRequest::ArmorDrop { guid });
            self.change_object_mode(guid, 2);
            if let Some(object) = self.object_mut(guid) {
                object.targetable = false;
            }
        }
        true
    }

    /// A neutral rack drops a level-appropriate weapon, opens and becomes untargetable.
    fn spawn_weapon_drop(&mut self, guid: u32) -> bool {
        if self.object(guid).is_some_and(|object| object.mode == 0) {
            self.object_requests.push(ObjectRequest::WeaponDrop { guid });
            self.change_object_mode(guid, 2);
            if let Some(object) = self.object_mut(guid) {
                object.targetable = false;
            }
        }
        true
    }

    /// Consume one charge only if the well heals or cures the player. Reduce the mode at each
    /// `Parm[2]` boundary and schedule event 2 after `Parm[0] + 1` frames.
    fn activate_healing_well(&mut self, guid: u32, context: &mut OperateContext<'_>, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid).cloned() else { return false };
        let charges = object.shrine;
        if charges == 0 {
            return false;
        }
        let parm = object.shape.parm;
        let _ = outcome;
        if !(context.apply_well_healing)(WellHealing { percent: parm[1], flags: parm[3] }) {
            return false;
        }
        let charges = charges - 1;
        let doubled = (parm[2] * 2) as u8;
        // Values of 0 or 1 can leave a zero divisor. Act I well rows avoid both.
        if charges <= doubled && doubled / 2 != 0 && parm[2] != 0 && charges % (doubled / 2) == 0 {
            self.change_object_mode(guid, (2 - i32::from(charges) / parm[2]) as u8);
        }
        if let Some(object) = self.object_mut(guid) {
            object.shrine = charges;
        }
        self.set_object_event(guid, slot::FILL_PROGRESS, self.frame.wrapping_add(1).wrapping_add(parm[0] as u32));
        false
    }

    /// Event 2 restores one charge or growth stage and changes mode at each `Parm[2]` boundary.
    /// Halt for zero stage size, a full object (0xdc) or a level beyond the byte-sized cap (0xe3).
    fn update_fill_progress(&mut self, guid: u32) -> Result<(), Halt> {
        let Some(object) = self.object(guid) else { return Ok(()) };
        let level = i32::from(object.shrine);
        let parm2 = object.shape.parm[2];
        if parm2 == 0 {
            return Err(Halt("ObjectModeUpdateFillProgress: Parm[2] 0 divides by zero"));
        }
        if level / parm2 >= 2 {
            return Err(Halt("ObjectModeUpdateFillProgress: fill level at the default size (0xdc)"));
        }
        let stage = object.shrine.wrapping_add(1);
        let doubled = (parm2 * 2) as u8;
        if i32::from(doubled) - level < 0 {
            if let Some(object) = self.object_mut(guid) {
                object.shrine = doubled;
            }
            return Err(Halt("ObjectModeUpdateFillProgress: fill level past the doubled size (0xe3)"));
        }
        if let Some(object) = self.object_mut(guid) {
            object.shrine = stage;
        }
        if stage <= doubled && doubled / 2 != 0 && stage % (doubled / 2) == 0 {
            self.change_object_mode(guid, (2 - i32::from(stage) / parm2) as u8);
        }
        if let Some(object) = self.object_mut(guid) {
            object.do_update = true;
        }
        self.link_object_update(guid);
        Ok(())
    }

    /// Only neutral chests can open. Check the lock before rolling quality and drops. Class 0x18d
    /// uses a roll modulo 10,000 for the deferred drop chain.
    fn open_sparkly_chest(&mut self, guid: u32, context: &mut OperateContext<'_>, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid).cloned() else { return true };
        if object.mode != 0 {
            return true;
        }
        let locked = object.shrine & 0x80 != 0;
        let mut count = 0;
        if locked {
            if context.player_class != ASSASSIN && !(context.consume_key)() {
                outcome.sounds.push(SOUND_LOCKED);
                return true;
            }
            // The immediate owner notification leaves the sound pending for the player update.
            outcome.sounds.push(SOUND_UNLOCKED);
            outcome.packets.push(player_sound(context.player_guid, u16::from(SOUND_UNLOCKED)));
            count = 1;
        }
        count += 1;
        let sparkly = object.spark & 1 != 0;
        let quality = if sparkly {
            // A roll below 5% selects rare (6), otherwise magic (4).
            let draw = self.population.control_seed().draw();
            if (draw % 100) < 5 { 6 } else { 4 }
        } else {
            -1
        };
        if object.class != NO_DROP_DRAW_CLASS {
            // Even a guaranteed attempt on a sparkly or locked chest consumes the gate draw.
            let draw = self.population.control_seed().draw();
            if (draw % 100) >= 25 || sparkly || locked {
                self.object_requests.push(ObjectRequest::ChestDrops { guid, client: Some(context.client), count, quality, retry_magic: sparkly });
            }
        } else {
            let roll = self.population.control_seed().draw() % 10000;
            self.object_requests.push(ObjectRequest::SparklyChestDrops { guid, client: Some(context.client), roll });
        }
        // Complete the opening after the drop request.
        if object.shape.modes[1] != 0 {
            self.change_object_mode(guid, 1);
            self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(object.shape.mode_end(1)));
        } else {
            self.change_object_mode(guid, 2);
        }
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        if object.drop_code != 0 {
            self.object_requests.push(ObjectRequest::RewardItem { guid, code: object.drop_code });
        }
        self.operate_callback(guid, object.shrine & 0x7f);
        true
    }

    /// Toggle a door subject to timing and collision checks.
    fn toggle_door(&mut self, map: &mut CollisionMap, guid: u32, context: &mut OperateContext<'_>, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid).cloned() else { return true };
        if context.tick < object.door_tick.wrapping_add(DOOR_DEBOUNCE_MS) {
            return true;
        }
        let [sx, sy] = object.shape.size.map(|v| v.max(0) as u32);
        let [x, y] = object.position;
        let new_mode = match object.mode {
            6 | 0 => {
                if object.mode == 6 && !(context.consume_key)() {
                    outcome.sounds.push(SOUND_LOCKED);
                    return true;
                }
                self.remove_object_collision(map, guid);
                2
            }
            2 | 5 => {
                if map.check_vector(Some(object.room), x, y, sx, sy, DOOR_CLOSE_MASK) == 0 {
                    self.block_object_collision(map, guid);
                    0
                } else if map.check_vector(Some(object.room), x, y, sx, sy, DOOR_BLOCKED_MASK) != 0 {
                    self.change_object_mode(guid, 4);
                    if let Some(object) = self.object_mut(guid) {
                        object.door_tick = context.tick;
                    }
                    return true;
                } else if object.mode == 5 {
                    return true;
                } else {
                    5
                }
            }
            _ => return true,
        };
        self.change_object_mode(guid, new_mode);
        if let Some(object) = self.object_mut(guid) {
            object.door_tick = context.tick;
        }
        true
    }

    /// Mark an intact barrel as operating and untargetable. Defer the blast until the host can
    /// traverse players, monsters and objects together. Damage and chain reactions follow room
    /// order before collision removal and event 1.
    fn detonate_barrel(&mut self, guid: u32) -> bool {
        let Some(object) = self.object(guid) else { return false };
        if object.mode != 0 {
            return false;
        }
        self.change_object_mode(guid, 1);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        self.object_requests.push(ObjectRequest::BarrelBlast { guid });
        false
    }

    /// Toggle between Neutral and Operating.
    fn activate_simple(&mut self, guid: u32) -> bool {
        match self.object(guid).map(|object| object.mode) {
            Some(0) => self.change_object_mode(guid, 1),
            Some(1) => self.change_object_mode(guid, 0),
            _ => {}
        }
        false
    }

    /// Operation 11 makes a neutral object untargetable while operating. Operating or opened
    /// objects return to Neutral.
    fn operate_function_11(&mut self, guid: u32) -> bool {
        match self.object(guid).map(|object| object.mode) {
            Some(0) => {
                self.change_object_mode(guid, 1);
                if let Some(object) = self.object_mut(guid) {
                    object.targetable = false;
                }
            }
            Some(1 | 2) => self.change_object_mode(guid, 0),
            _ => {}
        }
        true
    }

    /// Enable the level's waypoint. A neutral waypoint starts opening with event 1. While opening
    /// or open, it sends 0x63 and records the interaction unless the player is busy trading.
    fn activate_waypoint(&mut self, guid: u32, context: &OperateContext<'_>, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid) else { return true };
        let (room, mode, end) = (object.room, object.mode, object.shape.mode_end(1));
        let level = self.rooms[room].level;
        if context.client >= self.waypoints.len() {
            self.waypoints.resize(context.client + 1, new_waypoints());
        }
        if let Some(id) = self.waypoint_id(level) {
            enable_waypoint(&mut self.waypoints[context.client], id);
        }
        match mode {
            0 => {
                self.change_object_mode(guid, 1);
                self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
            }
            1 | 2 if !context.hand_item => {
                outcome.packets.push(waypoint_list_packet(guid, &self.waypoints[context.client]));
                if context.client >= self.interact.len() {
                    self.interact.resize(context.client + 1, None);
                }
                self.interact[context.client] = Some(guid);
            }
            _ => {}
        }
        true
    }

    /// Validate the waypoint object and clear the interaction. Only an enabled waypoint in another
    /// level permits travel.
    pub(crate) fn take_waypoint(&mut self, client: usize, waypoint: u32, level: i32) -> Option<WaypointTravel> {
        let object = self.object(waypoint)?;
        if object.shape.operate != operate::WAYPOINT {
            return None;
        }
        let current = self.rooms[object.room].level;
        self.clear_interact_info(client);
        if current == level || level == 0 {
            return None;
        }
        let id = self.waypoint_id(level)?;
        if !self.waypoints.get(client).is_some_and(|words| check_waypoint(words, id)) {
            return None;
        }
        let spawn_kind = if WAYPOINT_KIND_D_LEVELS.contains(&level) { 0xd } else { 0 };
        Some(WaypointTravel { level, spawn_kind })
    }

    /// Validate waypoint travel before relocation. A refusal clears the interaction if it targets
    /// this waypoint. Sorceresses have range 0x16 and other classes have range 10.
    pub(crate) fn can_take_waypoint(&mut self, client: usize, guid: u32, level: i32, at: [i32; 2], class: u8) -> Result<(), &'static str> {
        let refused = |world: &mut Self, reason| {
            if world.interact.get(client).copied().flatten() == Some(guid) {
                world.clear_interact_info(client);
            }
            Err(reason)
        };
        let Some(object) = self.object(guid) else { return refused(self, "no such waypoint") };
        // The act test: the act room set is Act I only.
        let range = if class == 1 { 0x16 } else { 10 };
        // Check both axes using the unsigned 16-bit x coordinate.
        let target = object.position.map(|v| i32::from(v as u16));
        if (at[0] - target[0]).abs() > range || (at[1] - target[1]).abs() > range {
            return refused(self, "waypoint out of range");
        }
        if level == 0 {
            return Ok(());
        }
        // Missing levels and levels without waypoints are invalid destinations.
        let Some(id) = self.waypoint_id(level) else { return refused(self, "level without a waypoint") };
        match self.waypoints.get(client).is_some_and(|words| check_waypoint(words, id)) {
            true => Ok(()),
            false => refused(self, "waypoint not enabled"),
        }
    }

    /// Prepend the player's arrival position and room to pending waypoint activations.
    pub(crate) fn alloc_waypoint_activation(&mut self, at: [i32; 2], room: usize) {
        self.population.waypoint_activations.insert(0, (at, room));
    }

    /// Open a secret door.
    fn open_secret_door(&mut self, map: &mut CollisionMap, guid: u32) -> bool {
        let Some(object) = self.object(guid) else { return true };
        if object.mode != 0 {
            return true;
        }
        let end = object.shape.mode_end(1);
        self.change_object_mode(guid, 1);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        self.remove_object_collision(map, guid);
        true
    }

    /// Timed doors (61) clear collision while opening and schedule completion one frame after the
    /// animation. Closing restores collision and Neutral mode.
    fn open_timed_door(&mut self, map: &mut CollisionMap, guid: u32, context: &OperateContext<'_>) -> bool {
        let Some(object) = self.object(guid).cloned() else { return true };
        if context.tick < object.door_tick.wrapping_add(DOOR_DEBOUNCE_MS) {
            return true;
        }
        match object.mode {
            0 => {
                self.remove_object_collision(map, guid);
                self.change_object_mode(guid, 1);
                if let Some(o) = self.object_mut(guid) {
                    o.door_tick = context.tick;
                }
                let end = (object.shape.frame_cnt[1] >> 8).wrapping_add(1);
                self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
            }
            2 => {
                self.block_object_collision(map, guid);
                self.change_object_mode(guid, 0);
                if let Some(o) = self.object_mut(guid) {
                    o.door_tick = context.tick;
                }
            }
            _ => {}
        }
        true
    }

    /// Make the bookshelf untargetable and open it. A roll modulo 20 above 12 and a second low bit
    /// select a book or scroll and its type before requesting the reward.
    fn search_bookshelf(&mut self, guid: u32) -> bool {
        let Some(object) = self.object(guid) else { return true };
        if object.mode != 0 {
            return true;
        }
        self.change_object_mode(guid, 2);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        let first = self.population.control_seed().draw();
        let second = self.population.control_seed().draw();
        let code = if (first % 0x14) as i32 > 0xc {
            if second & 1 != 0 { 0x206b_6269 } else { 0x206b_6274 }
        } else if second & 1 != 0 {
            0x2063_7369
        } else {
            0x2063_7374
        };
        if let Some(object) = self.object_mut(guid) {
            object.drop_code = code;
        }
        self.object_requests.push(ObjectRequest::RewardItem { guid, code });
        true
    }

    /// Apply physical and fire counterattacks, then enter mode 1 and schedule event 1.
    fn exploding_trap(&mut self, guid: u32, context: &OperateContext<'_>) -> bool {
        let Some(object) = self.object(guid) else { return false };
        if object.mode != 0 {
            return false;
        }
        let end = object.shape.mode_end(1);
        self.object_requests.push(ObjectRequest::TrapCounterAttack { guid, client: context.client });
        self.change_object_mode(guid, 1);
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        false
    }

    /// Request Wirt's Leg. On success enter mode 1 and schedule event 1 and event 7 at +10.
    fn spawn_reward_item(&mut self, guid: u32) -> bool {
        let Some(object) = self.object(guid) else { return true };
        if object.mode != 0 {
            return true;
        }
        const WIRTS_LEG: u32 = 0x2067_656c;
        if let Some(object) = self.object_mut(guid) {
            object.drop_code = WIRTS_LEG;
        }
        self.object_requests.push(ObjectRequest::SpawnRewardItem { guid, code: WIRTS_LEG });
        true
    }

    /// A roll below 90% requests loot and enters mode 5 on a drop. Otherwise enter mode 1, schedule
    /// event 1 and arm event 9 after 20 frames.
    fn open_unlocked_chest(&mut self, guid: u32, context: &OperateContext<'_>) -> bool {
        let Some(object) = self.object(guid) else { return false };
        if object.mode != 0 {
            return false;
        }
        let end = object.shape.mode_end(1);
        if ((self.population.control_seed().draw() % 100) as i32) < 0x5a {
            self.object_requests.push(ObjectRequest::UnlockedChestDrop { guid, client: context.client });
        } else {
            self.change_object_mode(guid, 1);
            self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
            self.set_object_event(guid, slot::KILL, self.frame.wrapping_add(0x14));
        }
        false
    }

    /// Start the untargetable animation and event 1. Schedule loot after `Parm[1] + 1` frames,
    /// clear collision if mode 1 lacks it, dispatch the callback and store the attacker's GUID.
    fn timed_destructible(&mut self, map: &mut CollisionMap, guid: u32, context: &OperateContext<'_>) -> bool {
        let Some(object) = self.object(guid) else { return true };
        if object.mode != 0 {
            return true;
        }
        let (end, parm1, keeps_collision, byte) =
            (object.shape.mode_end(1), object.shape.parm[1], object.shape.has_collision[1] != 0, object.shrine);
        self.change_object_mode(guid, 1);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
            object.timer_owner = Some(context.player_guid);
        }
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        self.set_object_event(guid, slot::CHEST_LOOT, self.frame.wrapping_add((parm1 as u32).wrapping_add(1)));
        if !keeps_collision {
            self.remove_object_collision(map, guid);
        }
        self.operate_callback(guid, byte & 0x7f);
        true
    }

    /// In town, set the stash interaction, send trade request 0x10 in packet 0x77 and rebuild book
    /// counts.
    fn open_stash(&mut self, guid: u32, context: &OperateContext<'_>, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid) else { return false };
        let stash_in_town = self.rooms[object.room].level == self.town_level;
        if object.class == STASH_CLASS && context.in_town && stash_in_town {
            if context.client >= self.interact.len() {
                self.interact.resize(context.client + 1, None);
            }
            self.interact[context.client] = Some(guid);
            outcome.packets.push(vec![0x77, 0x10]);
            self.object_requests.push(ObjectRequest::RebuildBookQuantities { client: context.client });
        }
        false
    }

    /// First warp in the room, newest first.
    fn first_room_warp(&self, room: usize) -> Option<u32> {
        self.warps.iter().rev().find(|warp| warp.room == room).map(|warp| warp.guid)
    }

    /// Neutral monster chests (1 and 68) defer opening until the first loot roll returns an item.
    fn open_monster_chest(&mut self, guid: u32, context: &OperateContext<'_>, boss: bool) -> bool {
        if self.object(guid).is_some_and(|object| object.mode == 0) {
            self.object_requests.push(ObjectRequest::MonsterChest { guid, client: context.client, boss });
        }
        true
    }

    /// After a drop, start opening, disable targeting, schedule event 1 and draw once. Clear
    /// collision if mode 1 lacks it and dispatch the low seven callback bits. Operation 1 spawns a
    /// trap monster in Skill1 when the draw modulo 10,000 exceeds 0x1fff. Operation 68 spawns a
    /// unique pack when the draw modulo 0xff is at most unsigned `Parm[7]`.
    pub(crate) fn finish_monster_chest(&mut self, map: &mut CollisionMap, guid: u32, boss: bool) -> io::Result<()> {
        let Some(object) = self.object(guid) else { return Ok(()) };
        let (room, end, keeps_collision, byte, parm7) =
            (object.room, object.shape.mode_end(1), object.shape.has_collision[1] != 0, object.shrine, object.shape.parm[7]);
        let level = self.rooms[room].level;
        self.change_object_mode(guid, 1);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        let draw = self.population.control_seed().draw();
        if boss {
            if draw % 0xff <= parm7 as u32 {
                self.spawn_boss_chest_pack(map, guid, level)?;
            }
        } else if (draw % 10000) & !0x1fff != 0 {
            // A level whose monster region this world does not hold has no trap monster here.
            if let Some(class) = self.trap_monster_class(level) {
                self.spawn_monster_from_object(map, guid, class)?;
            }
        }
        if !keeps_collision {
            self.remove_object_collision(map, guid);
        }
        self.operate_callback(guid, byte & 0x7f);
        Ok(())
    }

    /// Use the first regional monster class with bit 2 of MonStats2 mDT set for the unique pack.
    fn spawn_boss_chest_pack(&mut self, map: &mut CollisionMap, guid: u32, level: i32) -> io::Result<()> {
        let region = if level == self.town_level {
            &self.population.town_region
        } else {
            match self.population.wild.iter().find(|wild| wild.id == level) {
                Some(wild) => &wild.region,
                None => return Ok(()),
            }
        };
        let class = region
            .fields
            .iter()
            .take(region.counter)
            .map(|field| i32::from(field.class as i16))
            .find(|&class| self.population.monster_mode_flag(class, 2));
        match class {
            Some(class) => self.spawn_object_unique_pack(map, guid, class),
            None => Ok(()),
        }
    }

    /// Kicking a neutral trap chest clears targeting and collision. Spawn a trap monster when the
    /// first draw modulo 10,000 exceeds 0x1fff. Roll loot when the second draw modulo 100 is at
    /// most 0x14. Event 1 follows the animation.
    fn open_trap_chest_kick(
        &mut self,
        map: &mut CollisionMap,
        guid: u32,
        context: &OperateContext<'_>,
        outcome: &mut OperateOutcome,
    ) -> io::Result<bool> {
        let Some(object) = self.object(guid) else { return Ok(false) };
        if object.mode != 0 {
            return Ok(false);
        }
        let (room, end) = (object.room, object.shape.mode_end(1));
        let level = self.rooms[room].level;
        outcome.kick = Some(guid);
        self.change_object_mode(guid, 1);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = false;
        }
        self.remove_object_collision(map, guid);
        if (self.population.control_seed().draw() % 10000) & !0x1fff != 0
            && let Some(class) = self.trap_monster_class(level)
        {
            self.spawn_monster_from_object(map, guid, class)?;
        }
        if self.population.control_seed().draw() % 100 <= 0x14 {
            self.object_requests.push(ObjectRequest::ChestDrops { guid, client: Some(context.client), count: 1, quality: -1, retry_magic: false });
        }
        self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        Ok(false)
    }

    /// Open a neutral stairway. An open stairway uses the room's first warp and halts if none
    /// exists.
    fn use_stairway(&mut self, guid: u32, outcome: &mut OperateOutcome) -> io::Result<bool> {
        let Some(object) = self.object(guid) else { return Ok(true) };
        let room = object.room;
        match object.mode {
            0 => self.change_object_mode(guid, 2),
            2 => {
                let warp = self.first_room_warp(room).ok_or_else(|| io::Error::other("ObjectUseStairway: no warp in the object's room (halt 0x40e)"))?;
                outcome.player_move = Some(PlayerMove::TakeStairs { warp });
            }
            _ => {}
        }
        Ok(true)
    }

    /// Open a neutral waygate with event 1. Once open, search this room and then neighbors in list
    /// order for the first warp. Without a warp the player stays put.
    fn use_waygate(&mut self, guid: u32, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid) else { return true };
        let (room, end) = (object.room, object.shape.mode_end(1));
        match object.mode {
            0 => {
                self.change_object_mode(guid, 1);
                self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
            }
            2 => {
                let warp = self
                    .first_room_warp(room)
                    .or_else(|| self.adjacent(room).iter().filter(|&&near| near != room).find_map(|&near| self.first_room_warp(near)));
                if let Some(warp) = warp {
                    outcome.player_move = Some(PlayerMove::TakeStairs { warp });
                }
            }
            _ => {}
        }
        true
    }

    /// Operation 50 uses an open waygate and otherwise returns zero.
    fn use_stair_alias(&mut self, guid: u32, outcome: &mut OperateOutcome) -> bool {
        if self.object(guid).is_some_and(|object| object.mode == 2) {
            return self.use_waygate(guid, outcome);
        }
        false
    }

    /// A player outside trade needs a gem to activate a neutral obelisk. Refusal plays sound 0x13.
    /// Success sets interaction mode 3 and sends UI type 0 in 0x58. Reusing the same obelisk clears
    /// the interaction and returns it to Operating.
    fn use_obelisk(&mut self, guid: u32, context: &OperateContext<'_>, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid) else { return true };
        match object.mode {
            0 if !context.hand_item => {
                if !context.has_gem {
                    outcome.sounds.push(SOUND_NO_GEM);
                    return true;
                }
                if context.client >= self.interact.len() {
                    self.interact.resize(context.client + 1, None);
                }
                self.interact[context.client] = Some(guid);
                self.change_object_mode(guid, 3);
                // The UI state byte after the type is not written by the operate (unresolved);
                // 0 as the other 0x58 senders.
                let mut packet = vec![0x58];
                packet.extend_from_slice(&guid.to_le_bytes());
                packet.extend_from_slice(&[0, 0]);
                outcome.packets.push(packet);
            }
            3 if self.interact_info(context.client) == Some(guid) => {
                self.clear_interact_info(context.client);
                self.change_object_mode(guid, 1);
            }
            _ => {}
        }
        true
    }

    /// Find another pad of the same class in room order, searching the current room first and then
    /// its neighbors. Warp within the room containing the match.
    fn use_teleport_pad(&mut self, guid: u32, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid) else { return false };
        let (room, class) = (object.room, object.class);
        let find = |world: &Self, near: usize| {
            world.room_objects(near).into_iter().find(|other| other.guid != guid && other.class == class).map(|other| other.position)
        };
        let target = find(self, room).map(|position| (room, position)).or_else(|| {
            self.adjacent(room).iter().filter(|&&near| near != room).find_map(|&near| find(self, near).map(|position| (near, position)))
        });
        if let Some((room, position)) = target {
            outcome.player_move = Some(PlayerMove::WarpToObject { room, position });
        }
        false
    }

    /// A neutral slime door loses collision and takes its targeting flag from `Selectable[1]`.
    /// Schedule event 1 only if an opened mode exists.
    fn open_slime_door(&mut self, map: &mut CollisionMap, guid: u32) -> bool {
        let Some(object) = self.object(guid) else { return true };
        if object.mode != 0 {
            return true;
        }
        let (selectable, opens, end) = (object.shape.selectable[1] != 0, object.shape.modes[2] != 0, object.shape.mode_end(1));
        self.change_object_mode(guid, 1);
        self.remove_object_collision(map, guid);
        if let Some(object) = self.object_mut(guid) {
            object.targetable = selectable;
        }
        if opens {
            self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
        }
        true
    }

    /// First use starts opening with event 1. Later uses travel to Palace Cellar 3 (type 0) or the
    /// Arcane Sanctuary (type 0xb), then update the source level's quest state.
    fn arcane_sanctuary_portal(&mut self, guid: u32, outcome: &mut OperateOutcome) -> bool {
        let Some(object) = self.object(guid) else { return false };
        let (room, end) = (object.room, object.shape.mode_end(1));
        if object.mode == 0 {
            self.change_object_mode(guid, 1);
            self.set_object_event(guid, slot::OPEN, self.frame.wrapping_add(end));
            return false;
        }
        let from_level = self.rooms[room].level;
        let (level, spawn_type) = match from_level {
            ARCANE_SANCTUARY => (PALACE_CELLAR_3, 0),
            PALACE_CELLAR_3 => (ARCANE_SANCTUARY, ARCANE_SPAWN_TYPE),
            _ => return false,
        };
        outcome.player_move = Some(PlayerMove::ArcanePortal { level, spawn_type, from_level });
        false
    }

    /// Set portal flag bits 0 and 2. Class 100 leads to Duriel's Lair, class 0x179 uses the shrine
    /// byte, and any other class halts for lack of a destination.
    fn activate_portal_object(&mut self, guid: u32, outcome: &mut OperateOutcome) -> io::Result<bool> {
        let Some(object) = self.object_mut(guid) else { return Ok(false) };
        object.portal_flags |= 5;
        let level = match object.class {
            DURIEL_PORTAL_CLASS => LEVEL_DURIELS_LAIR,
            LEVEL_PORTAL_CLASS => i32::from(object.shrine),
            _ => return Err(io::Error::other("ObjectActivatePortalObject: no level for the object's class (halt 0xfcd)")),
        };
        outcome.player_move = Some(PlayerMove::SpawnInLevel { level });
        Ok(false)
    }

    /// After activation, defer the Guardian check and travel from Durance 3 to the Act IV quest
    /// handler.
    fn portal_to_act4(&mut self, guid: u32, context: &OperateContext<'_>) -> bool {
        if self.object(guid).is_some_and(|object| object.mode != 0) {
            self.object_requests.push(ObjectRequest::QuestOperate { guid, client: context.client, operate_fn: operate::PORTAL_TO_ACT4 });
        }
        false
    }

    /// Dispatch due object events in insertion order. Later deadlines wait for a future frame. The
    /// first [`Halt`] ends dispatch.
    pub(crate) fn dispatch_object_events(&mut self, map: &mut CollisionMap, frame: u32) -> Result<(), Halt> {
        self.frame = frame;
        let mut index = 0;
        while index < self.object_events.len() {
            if self.object_events[index].at > frame {
                index += 1;
                continue;
            }
            let event = self.object_events.remove(index);
            self.object_event(map, event)?;
        }
        Ok(())
    }

    fn object_event(&mut self, map: &mut CollisionMap, event: ObjectEvent) -> Result<(), Halt> {
        let Some(object) = self.object(event.guid) else { return Ok(()) };
        let mut unit = object.timer_unit();
        let row = object.timer_row();
        let hover = object.hover.as_ref().map(|(_, expire)| *expire);
        let effects: Vec<ObjectEffect<u32>> = match event.kind {
            slot::OPEN => object_timers::open_object(&mut unit, &row),
            slot::DEACTIVATE_SHRINE => object_timers::deactivate_shrine(&mut unit, &row),
            slot::HOVER_TEXT_EXPIRY => object_timers::update_hover_text_expiry(hover, self.frame as i32),
            slot::FILL_PROGRESS => return self.update_fill_progress(event.guid),
            slot::CHEST_TYPE => {
                self.dispatch_chest_type(map, event.guid);
                return Ok(());
            }
            slot::KILL | slot::TRAP | slot::PROXIMITY | slot::QUEST_ACTIVATION | slot::CHEST_LOOT | slot::RED_PORTAL | slot::DAY_NIGHT => {
                self.object_requests.push(ObjectRequest::Event { guid: event.guid, kind: event.kind });
                return Ok(());
            }
            _ => return Ok(()),
        };
        // Callbacks may set the mode directly or queue an animation update.
        if let Some(object) = self.object_mut(event.guid) {
            object.mode = unit.mode as u8;
            object.activating = unit.activating_player_guid;
            if event.kind == slot::OPEN && object.mode == 2 && object.is_owned_red_portal() {
                object.targetable = object.shape.selectable[2] != 0;
                object.do_update = true;
                self.link_object_update(event.guid);
            }
        }
        for effect in effects {
            match effect {
                ObjectEffect::SetEvent { kind, frame } => self.set_object_event(event.guid, kind, frame as u32),
                ObjectEffect::ChangeMode { mode, .. } => self.change_object_mode(event.guid, mode as u8),
                ObjectEffect::LinkUpdate { flag } => {
                    if let Some(object) = self.object_mut(event.guid) {
                        if flag & object_timers::UNITFLAG_DOUPDATE != 0 {
                            object.do_update = true;
                        }
                        if flag & object_timers::UNITFLAG_HASTXTMSG != 0 {
                            object.has_text = true;
                        }
                    }
                    self.link_object_update(event.guid);
                }
                ObjectEffect::RemoveCollision => self.remove_object_collision(map, event.guid),
                ObjectEffect::FreeHoverText => {
                    if let Some(object) = self.object_mut(event.guid) {
                        object.hover = None;
                    }
                }
                ObjectEffect::AttachSound { event: sound } => self.attach_object_sound(event.guid, sound),
                ObjectEffect::CounterAttack { .. } => {}
            }
        }
        Ok(())
    }
}

/// Subtract half of both object widths from each axis distance, clamp at zero and add half the
/// shorter gap to the longer gap.
pub(crate) fn collision_distance(unit: [i32; 2], unit_size: [i32; 2], target: [i32; 2], target_size: [i32; 2]) -> i32 {
    let adjust = -(target_size[0] / 2) - unit_size[0] / 2;
    let dx = ((target[0] - unit[0]).abs() + adjust).max(0);
    let dy = ((target[1] - unit[1]).abs() + adjust).max(0);
    if dx <= dy { (dx + dy * 2) / 2 } else { (dy + dx * 2) / 2 }
}

use super::generated::World;
