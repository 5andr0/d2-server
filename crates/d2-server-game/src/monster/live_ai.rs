//! Connect monster AI decisions to the live area.
//!
//! AI reserves ID zero for no unit. Translate live unit indices by adding one so the first player
//! remains addressable. Object IDs start at `OBJECT_BASE`.
//!
//! The view provides command queues, targeting, placement, collision, doors, sounds and quest state.
//!
//! Assumptions include continuing the room seed after population, counting commands per area and
//! visiting objects after the room's linked players and monsters.

use std::collections::BTreeMap;

use super::{Ctx, Event, Rules, State, Unit, expansion_area_level, init_stats, room_level, size_x};
use crate::monster::ai::{self, AiGeneral, AiHost, AiMonster, AiParam, ModeChange, MonStatsAi, SkillField, UNIT_MONSTER, UNIT_PLAYER, UnitId};
use crate::monster::ai_act1::can_spawn_monster_at;
use crate::monster::ai_act5_minions::{hit_test_points, test_if_monster_can_hit_target};
use crate::monster::ai_pet::UNITFLAGEX_TELEPORTED;
use crate::monster::ai_scan::{FAR, Scan, for_each};
use crate::monster::boundary::B;
use crate::monster::hit::HitHost;
use crate::monster::monstats::MonStatsTable;
use crate::quest::{a2q4, a2q5, a2q6, hooks};
use crate::seed::Seed;

#[path = "live_ai/izual.rs"]
mod izual;
#[path = "live_ai/act_two.rs"]
mod act_two;
#[path = "live_ai/act_three.rs"]
mod act_three;
#[path = "live_ai/anya.rs"]
mod anya;
#[path = "live_ai/rescue.rs"]
mod rescue;
#[path = "live_ai/departure.rs"]
mod departure;
#[cfg(test)]
#[path = "live_ai/component_tests.rs"]
mod component_tests;

pub(crate) use crate::monster::ai_baal::CLASS_BAAL as BAAL_TO_STAIRS;

/// Object unit type.
const UNIT_OBJECT: u32 = 2;
const CLASS_PRISON_BARRICADE: i32 = 0x1B2;
const CATAPULT_CLASSES: std::ops::RangeInclusive<i32> = 497..=500;
/// The AI ids of the area's objects start here.
pub(crate) const OBJECT_BASE: UnitId = 0x4000_0000;
/// Sentinel for a unit outside all node tables.
const NO_NODE_TABLE: i32 = 0xB;
/// Unit flag masks.
const UNITFLAG_TARGETABLE: u32 = 2;
const UNITFLAG_CANBEATTACKED: u32 = 4;
const UNITFLAG_ISVALIDTARGET: u32 = 8;
const UNITFLAG_NOTC: u32 = 0x0002_0000;
const UNITFLAG_NOXP: u32 = 0x0400_0000;
/// Collision mask for line-of-attack checks.
const HIT_TEST_MASK: u32 = 0x805;
/// Maximum random spawn attempts.
const SPAWN_TRIES: usize = 0x14;

/// Subtile bounds, nearby rooms and random seed for a live room.
#[derive(Clone, Debug)]
pub(crate) struct LiveRoom {
    /// Origin and dimensions in subtiles.
    pub(crate) rect: [i32; 4],
    /// Nearby rooms including this one.
    pub(crate) near: Vec<u32>,
    /// Room random seed.
    pub(crate) seed: Seed,
    pub(crate) town: bool,
    pub(crate) los_draw: bool,
    pub(crate) level: i32,
    /// Rooms without flag 0x800000 expose their level, including unpopulated presets, warp rooms and
    /// rooms bordering town.
    pub(crate) populated: bool,
}

impl LiveRoom {
    fn contains(&self, x: i32, y: i32) -> bool {
        let [x0, y0, w, h] = self.rect;
        x >= x0 && x < x0 + w && y >= y0 && y < y0 + h
    }
}

pub(crate) use crate::live_coords::LiveCoords;

/// Nonzero handle pairing a room with a coordinate entry.
fn coord_handle(room: u32, slot: usize) -> i32 {
    ((room as i32 + 1) << 10) | slot as i32
}

fn coord_from_handle(handle: i32) -> Option<(u32, usize)> {
    (handle > 0 && handle >> 10 > 0).then(|| ((handle >> 10) as u32 - 1, (handle & 0x3ff) as usize))
}

/// An object of the area (a door or another object a monster may meet).
#[derive(Clone, Debug)]
pub(crate) struct LiveObject {
    pub(crate) guid: u32,
    pub(crate) class: i32,
    pub(crate) pos: (i32, i32),
    pub(crate) size_x: i32,
    /// The current mode's footprint, lifted temporarily when a path targets the object.
    pub(crate) footprint: Option<crate::path::Footprint>,
    pub(crate) room: Option<u32>,
    pub(crate) mode: u32,
    /// Whether the object is a door.
    pub(crate) is_door: bool,
    /// Whether monsters can interact with this object.
    pub(crate) monster_ok: bool,
}

/// Resolve the death-spawned worm, Dried Corpse and Nihlathak's minion by level.
pub(crate) const SPAWN_BASE_CLASSES: [i32; 3] = [0x227, CLASS_DRIED_CORPSE, CLASS_MINION_EXP];

const CLASS_DRIED_CORPSE: i32 = 96;
const CLASS_MINION_EXP: i32 = 453;

/// The spawn columns of a monster class the spawn probe reads (MonStats2 via MonStatsEx).
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpawnRow {
    pub(crate) size_x: u8,
    pub(crate) spawn_col: u8,
}

impl SpawnRow {
    pub(super) fn collision_mask(self) -> u16 {
        match self.spawn_col {
            1 => 0x1c0,
            2 => 0x3f11,
            3 => 0,
            _ => 0x3c01,
        }
    }
}

/// Room warp exclusions for monster placement.
#[derive(Clone, Debug, Default)]
pub(crate) struct RoomWarps {
    /// Warp coordinates in subtiles.
    pub(crate) warps: Vec<(i32, i32)>,
    /// Squared exclusion distance from `Levels.txt`.
    pub(crate) warp_dist_sq: i32,
    /// Optional act spawn point in world subtiles.
    pub(crate) act_spawn: Option<(i32, i32)>,
}

/// Neighbor offsets for finding an open floor tile.
const DIAGONAL_OFFSETS: [(i32, i32); 4] = [(0, -3), (3, 0), (0, 3), (-3, 0)];
/// Monster collision bit.
const COLLIDE_MONSTER: u16 = 0x100;
/// Door collision bit.
const COLLIDE_DOOR: u16 = 0x800;

/// Pet movement reads backwards from the next free slot.
#[derive(Default)]
struct PlayerHistory {
    next: u8,
    positions: [(i32, i32); 20],
    last_tick: u32,
}

impl PlayerHistory {
    fn append(&mut self, pos: (i32, i32), tick: u32) {
        self.positions[usize::from(self.next)] = pos;
        self.next = (self.next + 1) % 20;
        self.last_tick = tick;
    }

    fn sample(&mut self, pos: (i32, i32), tick: u32) {
        // Compare the raw unsigned deadline, including when the addition wraps.
        if tick <= self.last_tick.wrapping_add(25) {
            return;
        }
        let (x, y) = self.positions[usize::from((self.next + 19) % 20)];
        let dx = pos.0.wrapping_sub(x);
        let dy = pos.1.wrapping_sub(y);
        if dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy)) > 45 {
            self.append(pos, tick);
        }
    }
}

/// Fallen scan the four slots in storage order and recheck each monster's current mode.
#[derive(Default)]
struct RoomDeaths {
    guids: [u32; 4],
    next: usize,
}

/// The AI state of the live area outside the units (keys are live unit indexes).
#[derive(Default)]
pub(crate) struct AiExt {
    /// Object interactions by client. The live host owns the targets in each act.
    pub(super) object_interactions: Vec<bool>,
    /// Completing the rescue needs the Act I world to return the town NPC and cage GUIDs.
    initialize_tristram: bool,
    /// The Tristram cage needs its room link before the next monster timer.
    pub(super) cain_cage_room: Option<u32>,
    /// Quest AI actions that need the Act V world to create units.
    anya_actions: Vec<anya::Action>,
    /// Player GUID and prisoner for each barricade check awaiting the Act V world.
    pub(crate) barricade_checks: Vec<(u32, crate::quest::Target)>,
    /// Per-monster command ring and current index.
    cmds: BTreeMap<UnitId, (Vec<[i32; 5]>, usize)>,
    /// Area-wide AI command counter.
    counter: i32,
    /// Per-monster map AI entries as (direction, x, y).
    map_ai: BTreeMap<UnitId, Vec<(i32, i32, i32)>>,
    /// Membership in node table 8 or 9.
    node: BTreeMap<UnitId, i32>,
    /// Units in tables 8 and 9, head first.
    tables: [Vec<UnitId>; 2],
    pub(crate) rooms: BTreeMap<u32, LiveRoom>,
    /// Keep deaths across room metadata refreshes until the room leaves the active list.
    deaths: BTreeMap<u32, RoomDeaths>,
    /// Act list order for level-wide quest effects and spotter searches beyond adjacent rooms.
    pub(super) room_order: Vec<u32>,
    /// Pending dead catapults by act, keyed by room origin in subtiles and monster class.
    inactive_catapults: [Vec<([i32; 2], i32)>; 5],
    /// Coordinate lists by room. Without a list, spawners use the entire room rectangle.
    pub(crate) coord_lists: BTreeMap<u32, LiveCoords>,
    /// Coordinate indices can be shared across rectangles. Only the list slot identifies
    /// the exact entry whose activation the monsters share.
    vision: BTreeMap<(u32, usize), ai::SpawnVision>,
    /// SuperUniques.txt Class per row.
    super_uniques: Vec<i32>,
    /// Treasure classes by row number and difficulty, independent of the quest index.
    pub(super) super_unique_treasure: Vec<[i16; 3]>,
    /// Superunique index used by quest kill checks.
    pub(super) super_unique_hc_idx: Vec<i32>,
    /// First row per index below 66, or -1 if absent.
    pub(super) super_unique_hardcoded: Vec<i32>,
    /// The whole MonStats table (rows of classes the area has no rules for).
    monstats: Option<MonStatsTable>,
    /// MonStats2 SizeX and spawnCol per class, for the spawn probe.
    spawn_rows: BTreeMap<i32, SpawnRow>,
    /// Arrow traps on the same level share a single variant for the life of the game.
    region_behavior: BTreeMap<i32, i32>,
    /// Levels.txt MonSpcWalk per level.
    spc_walk: BTreeMap<i32, u8>,
    pub(crate) objects: Vec<LiveObject>,
    /// Client slot to (player GUID, last field portal GUID). Closing the pair removes
    /// the object but leaves the player's stored GUID until another successful cast.
    player_portals: BTreeMap<usize, (u32, u32)>,
    /// Sound and update recipient attached this frame.
    pub(crate) sounds: BTreeMap<UnitId, (u16, Option<UnitId>)>,
    /// Bits `set_unit_flags` changed against the derived flags.
    flag_delta: BTreeMap<UnitId, u32>,
    /// Level-specific substitutions for [`SPAWN_BASE_CLASSES`].
    pub(crate) level_bases: BTreeMap<(i32, i32), i32>,
    /// Room-relative floor tile positions and flags for placement.
    pub(crate) floor_tiles: BTreeMap<u32, Vec<(i32, i32, u32)>>,
    /// Warp exclusion points by room.
    pub(crate) room_warps: BTreeMap<u32, RoomWarps>,
    /// External spawn coordinate entries by handle.
    pub(crate) foreign_coords: BTreeMap<i32, (i32, [i32; 4])>,
    player_history: BTreeMap<UnitId, PlayerHistory>,
    #[cfg(test)]
    pub(crate) history_tick_ms: Option<u32>,
    /// Last relocation destination until the first pending reveal callback runs.
    pub(super) player_reveals: BTreeMap<UnitId, (i32, i32)>,
    /// Every boundary call of the live AI in the AI id domain (tests).
    #[cfg(test)]
    pub(crate) calls: Vec<(B, Vec<i32>)>,
}

impl AiExt {
    pub(super) fn record_death(&mut self, room: u32, guid: u32) {
        let deaths = self.deaths.entry(room).or_default();
        deaths.guids[deaths.next] = guid;
        deaths.next = (deaths.next + 1) & 3;
    }

    pub(super) fn room_last_dead(&self, room: u32) -> [u32; 4] {
        self.deaths.get(&room).map_or([0; 4], |deaths| deaths.guids)
    }

    pub(super) fn spawn_vision(&mut self, room: u32, slot: usize) -> Option<ai::SpawnVision> {
        self.coord_lists.get(&room)?.entries.get(slot)?;
        Some(self.vision.entry((room, slot)).or_default().clone())
    }

    pub(super) fn vision_at(&mut self, room: u32, x: i32, y: i32) -> Option<ai::SpawnVision> {
        let slot = self.coord_lists.get(&room)?.slot_at(x, y)?;
        self.spawn_vision(room, slot)
    }

    pub(crate) fn monstats_ai(&self, class: i32) -> Option<&MonStatsAi> {
        self.monstats.as_ref().and_then(|t| t.ai(class))
    }

    /// Search after the current command and wrap around to check it last.
    fn find_cmd_index(&self, unit: UnitId, id: i32) -> Option<usize> {
        let (ring, cur) = self.cmds.get(&unit)?;
        (1..=ring.len()).map(|k| (cur + k) % ring.len()).find(|&i| ring[i][0] == id)
    }

    /// Catch-up frames can run close together. Position history, NPC stock and
    /// elapsed quest deadlines share a tick advanced by a monotonic clock.
    pub(crate) fn host_tick(&self) -> u32 {
        use crate::seed::streams::{CreationClock, HostClock};
        use std::{sync::LazyLock, time::Instant};

        #[cfg(test)]
        if let Some(tick) = self.history_tick_ms {
            return tick;
        }
        static ORIGIN: LazyLock<(Instant, u32)> = LazyLock::new(|| (Instant::now(), HostClock.tick_count()));
        ORIGIN.1.wrapping_add(crate::tick::scaled_elapsed_millis(ORIGIN.0, crate::tick::time_scale()) as u32)
    }

    /// Sample the post-step position, including the step that ends a path.
    pub(crate) fn record_player_history(&mut self, unit: UnitId, pos: (i32, i32)) {
        let tick = self.host_tick();
        self.player_history.entry(unit).or_default().sample(pos, tick);
    }

    /// Relocation bypasses both gates and restarts the sampling interval.
    pub(super) fn append_player_position(&mut self, unit: UnitId, pos: (i32, i32)) {
        let tick = self.host_tick();
        self.player_history.entry(unit).or_default().append(pos, tick);
    }

    /// Insert before the current command and select the new entry.
    pub(crate) fn new_cmd(&mut self, unit: UnitId, cmd: [i32; 5]) {
        let (ring, cur) = self.cmds.entry(unit).or_default();
        if ring.is_empty() {
            ring.push(cmd);
            *cur = 0;
        } else {
            ring.insert(*cur, cmd);
        }
    }

    /// Reset AI and install the hireling command (0x47).
    pub(crate) fn replace_cmd(&mut self, unit: UnitId, cmd: [i32; 5]) {
        self.cmds.insert(unit, (vec![cmd], 0));
    }

    /// Current command for tests.
    #[cfg(test)]
    pub(crate) fn current_cmd(&self, unit: UnitId) -> Option<[i32; 5]> {
        let (ring, cur) = self.cmds.get(&unit)?;
        ring.get(*cur).copied()
    }

    /// Return an existing command's arguments or create the command.
    pub(crate) fn cmd_if_not_exists(&mut self, unit: UnitId, id: i32) -> &mut [i32; 5] {
        let index = match self.find_cmd_index(unit, id) {
            Some(index) => index,
            None => {
                self.new_cmd(unit, [id, 0, 0, 0, 0]);
                self.cmds[&unit].1
            }
        };
        &mut self.cmds.get_mut(&unit).expect("ring").0[index]
    }

    /// Transfer map AI out of the monster.
    pub(crate) fn take_map_ai(&mut self, unit: UnitId) -> Option<Vec<(i32, i32, i32)>> {
        self.map_ai.remove(&unit)
    }

    /// Monster map AI for tests.
    #[cfg(test)]
    pub(crate) fn map_ai_of(&self, unit: UnitId) -> Option<&Vec<(i32, i32, i32)>> {
        self.map_ai.get(&unit)
    }

    /// The ring of a monster (tests).
    #[cfg(test)]
    pub(crate) fn commands(&self, unit: UnitId) -> Vec<[i32; 5]> {
        self.cmds.get(&unit).map(|(ring, _)| ring.clone()).unwrap_or_default()
    }

    /// Read the AI command counter for tests.
    #[cfg(test)]
    pub(crate) fn command_counter(&self) -> i32 {
        self.counter
    }

    #[cfg(test)]
    pub(crate) fn node_table(&self, table: usize) -> &[UnitId] {
        &self.tables[table - 8]
    }

    /// Remove node membership, commands, map AI, sounds and flag overrides when freeing a monster.
    pub(crate) fn forget_unit(&mut self, unit: UnitId) {
        self.cmds.remove(&unit);
        self.map_ai.remove(&unit);
        if let Some(table) = self.node.remove(&unit)
            && let Some(list) = self.tables.get_mut((table - 8) as usize)
        {
            list.retain(|&u| u != unit);
        }
        self.sounds.remove(&unit);
        self.flag_delta.remove(&unit);
    }
}

impl super::Area {
    /// Keep just the interaction flag for NPC decisions. Only the act's world can resolve
    /// the object or clear a stale target when a command needs it.
    pub(crate) fn set_object_interaction(&mut self, client: usize, active: bool) {
        let flags = &mut self.st.ai.object_interactions;
        if flags.len() <= client {
            flags.resize(client + 1, false);
        }
        flags[client] = active;
    }

    /// Only the field end of a player's town portal is a boss target. Other acts
    /// can still have an old GUID for this client after a replacement cast.
    pub(crate) fn sync_player_portals(&mut self, world: &crate::world::generated::World<'_>) {
        use crate::world::portal::TOWN_PORTAL;

        self.st.ai.objects.retain(|o| o.class != TOWN_PORTAL || o.room.and_then(|r| world.local_room(r as usize)).is_none());
        for (client, &guid) in world.unique_ids.iter().enumerate() {
            let Some(portal) = guid.and_then(|id| world.object(id)).filter(|o| o.class == TOWN_PORTAL) else { continue };
            let Some(owner) = portal.timer_owner else { continue };
            self.st.ai.player_portals.insert(client, (owner, portal.guid));
            self.add_object(LiveObject {
                guid: portal.guid,
                class: portal.class,
                pos: (portal.position[0], portal.position[1]),
                size_x: portal.shape.size[0],
                footprint: portal.path_footprint(),
                room: Some(world.global_room(portal.room) as u32),
                mode: u32::from(portal.mode),
                is_door: false,
                monster_ok: false,
            });
        }
    }

    /// Install the level's rooms (seed, rectangle, near list).
    pub(crate) fn set_rooms(&mut self, rooms: impl IntoIterator<Item = (u32, LiveRoom)>) {
        for (id, room) in rooms {
            if self.st.ai.rooms.insert(id, room).is_none() {
                self.st.ai.room_order.push(id);
            }
        }
    }

    /// Replace level-specific spawn class substitutions.
    #[allow(dead_code)]
    pub(crate) fn replace_level_bases(&mut self, bases: impl IntoIterator<Item = ((i32, i32), i32)>) {
        self.st.ai.level_bases = bases.into_iter().collect();
    }

    /// Replace coordinate lists using room keys.
    #[allow(dead_code)]
    pub(crate) fn replace_coord_lists(&mut self, lists: impl IntoIterator<Item = (u32, LiveCoords)>) {
        self.st.ai.coord_lists = lists.into_iter().collect();
        self.st.ai.vision.clear();
    }

    /// Replace the level's rooms: a host whose rooms are allocated and freed during the game
    /// installs the current act room list.
    #[allow(dead_code)]
    pub(crate) fn replace_rooms(&mut self, rooms: impl IntoIterator<Item = (u32, LiveRoom)>) {
        self.st.ai.rooms.clear();
        self.st.ai.room_order.clear();
        self.set_rooms(rooms);
        let ai = &mut self.st.ai;
        ai.deaths.retain(|room, _| ai.rooms.contains_key(room));
    }

    /// Replace only the rooms in `[range_start .. range_end)` (one act in a multi-act game).
    pub(crate) fn replace_rooms_in_range(
        &mut self,
        range_start: u32,
        range_end: u32,
        rooms: impl IntoIterator<Item = (u32, LiveRoom)>,
    ) {
        self.st.ai.rooms.retain(|&r, _| r < range_start || r >= range_end);
        self.st.ai.room_order.retain(|&r| r < range_start || r >= range_end);
        self.set_rooms(rooms);
        let ai = &mut self.st.ai;
        ai.deaths.retain(|&r, _| r < range_start || r >= range_end || ai.rooms.contains_key(&r));
    }

    /// Refresh from pending spawns. The record archive also contains monsters already restored.
    pub(crate) fn sync_inactive_catapults(&mut self, world: &crate::world::generated::World<'_>) {
        let act = crate::quest::act_of_level(world.town_level);
        let pending = &mut self.st.ai.inactive_catapults[usize::from(act)];
        pending.clear();
        for (room, spawns) in world.population.inactive.iter().enumerate() {
            for spawn in spawns {
                if CATAPULT_CLASSES.contains(&spawn.class) && spawn.type_flags & super::inactive::type_flag::DEAD != 0 {
                    pending.push((world.rooms[room].origin.map(|tile| tile * 5), spawn.class));
                }
            }
        }
    }

    /// Merge level base monster classes (`(level, class) -> base`) without clearing other acts.
    pub(crate) fn merge_level_bases(&mut self, bases: impl IntoIterator<Item = ((i32, i32), i32)>) {
        self.st.ai.level_bases.extend(bases);
    }

    /// Replace only the coord lists in `[range_start .. range_end)` (one act in a multi-act game).
    pub(crate) fn replace_coord_lists_in_range(
        &mut self,
        range_start: u32,
        range_end: u32,
        lists: impl IntoIterator<Item = (u32, LiveCoords)>,
    ) {
        self.st.ai.coord_lists.retain(|&r, _| r < range_start || r >= range_end);
        self.st.ai.coord_lists.extend(lists);
        // A refresh republishes existing lists. Only retired entries lose their activation.
        let ai = &mut self.st.ai;
        ai.vision.retain(|&(room, slot), _| {
            room < range_start || room >= range_end || ai.coord_lists.get(&room).is_some_and(|list| slot < list.entries.len())
        });
    }

    /// Install preset AI positions for this monster.
    pub(crate) fn set_map_ai(&mut self, unit: UnitId, positions: Vec<(i32, i32, i32)>) {
        self.st.ai.map_ai.insert(unit, positions);
    }

    /// Read the count and up to 0x200 records of 0x34 bytes from `superuniques.bin`. Class is at
    /// offset 4 and hcIdx at 8. Keep the first row for each index through 65.
    pub(crate) fn set_super_uniques(&mut self, bin: &[u8]) {
        let word = |at: usize| bin.get(at..at + 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let count = word(0).map_or(0, |c| (c as u32).min(0x200) as usize);
        let rows: Vec<(i32, i32)> = (0..count).map_while(|i| Some((word(4 + i * 0x34 + 4)?, word(4 + i * 0x34 + 8)?))).collect();
        let mut hardcoded = vec![-1; 66];
        for (row, &(_, hc)) in rows.iter().enumerate() {
            if let Some(slot) = usize::try_from(hc).ok().and_then(|hc| hardcoded.get_mut(hc))
                && *slot == -1
            {
                *slot = row as i32;
            }
        }
        self.st.ai.super_uniques = rows.iter().map(|&(class, _)| class).collect();
        self.st.ai.super_unique_treasure = bin.get(4..).unwrap_or_default()
            .chunks_exact(0x34)
            .take(rows.len())
            .map(|row| [0x2cusize, 0x2e, 0x30].map(|at| i16::from_le_bytes([row[at], row[at + 1]])))
            .collect();
        self.st.ai.super_unique_hc_idx = rows.iter().map(|&(_, hc)| hc).collect();
        self.st.ai.super_unique_hardcoded = hardcoded;
    }

    /// The whole MonStats table and the MonStats2 spawn columns of every class.
    pub(crate) fn set_monstats(&mut self, table: MonStatsTable, spawn_rows: BTreeMap<i32, SpawnRow>) {
        self.st.ai.monstats = Some(table);
        self.st.ai.spawn_rows = spawn_rows;
    }

    /// Whether MonStats has a row for `class`.
    pub(crate) fn has_monstats_row(&self, class: i32) -> bool {
        self.st.ai.monstats.as_ref().is_some_and(|table| table.ai(class).is_some())
    }

    pub(crate) fn has_monstats_table(&self) -> bool {
        self.st.ai.monstats.is_some()
    }

    pub(crate) fn super_unique_class_id(&self, index: usize) -> Option<i32> {
        self.st.ai.super_uniques.get(index).copied()
    }

    /// Levels.txt MonSpcWalk of a level.
    pub(crate) fn set_mon_spc_walk(&mut self, level: i32, value: u8) {
        self.st.ai.spc_walk.insert(level, value);
    }

    /// Add an object; returns its AI id.
    pub(crate) fn add_object(&mut self, object: LiveObject) -> UnitId {
        self.st.ai.objects.push(object);
        OBJECT_BASE + self.st.ai.objects.len() as UnitId - 1
    }

    pub(crate) fn ai_ext(&self) -> &AiExt {
        &self.st.ai
    }
}

/// The spawn row of a class the area has rules for.
fn rules_spawn_row(rules: &Rules) -> Option<SpawnRow> {
    rules.class.spawn_col.map(|spawn_col| SpawnRow { size_x: rules.class.size_x, spawn_col })
}

/// Read the installed spawn row, falling back to the class rules in a partial area.
pub(super) fn spawn_row(st: &State, class: i32) -> Option<SpawnRow> {
    if let Some(row) = st.ai.spawn_rows.get(&class) {
        return Some(*row);
    }
    std::iter::once(&st.rules).chain(st.classes.iter()).find(|r| r.class.id == class).and_then(rules_spawn_row)
}

/// What an AI id names.
enum Who<'s> {
    Nothing,
    Unit(&'s Unit),
    Object(&'s LiveObject),
}

/// View of the area during one AI decision.
pub(super) struct AiView<'v, 'a> {
    pub(super) ctx: &'v mut Ctx<'a>,
    /// The live index of the thinking monster.
    pub(super) unit: UnitId,
}

/// The MonStats interact flag of `class` (the area's class rules, else the MonStats table).
pub(super) fn monster_interacts(st: &State, class: i32) -> bool {
    monster_flag(st, class, 9)
}

/// MonStats flag `bit` of `class` (the area's class rules, else the MonStats table).
pub(super) fn monster_flag(st: &State, class: i32, bit: usize) -> bool {
    let row = std::iter::once(&st.rules).chain(st.classes.iter()).find(|r| r.class.id == class).map(|rules| rules.ai.clone());
    row.or_else(|| st.ai.monstats.as_ref().and_then(|t| t.ai(class)).cloned()).is_some_and(|row| row.flag(bit))
}

/// Derive unit flags for skill targeting.
pub(super) fn unit_flags(ctx: &mut Ctx<'_>, unit: UnitId) -> u32 {
    AiView { ctx, unit }.unit_flags(ai_id(unit))
}

/// Apply skill flag changes such as clearing a raven's attackability.
pub(super) fn set_unit_flag(ctx: &mut Ctx<'_>, unit: UnitId, mask: u32, on: bool) {
    let mut view = AiView { ctx, unit };
    let flags = view.unit_flags(ai_id(unit));
    view.set_unit_flags(ai_id(unit), if on { flags | mask } else { flags & !mask });
}

/// Live index -> AI id.
pub(super) fn ai_id(unit: UnitId) -> UnitId {
    unit + 1
}

/// The collision distance of two units at `a` and `b` of the sizes `a_size` and `b_size`: the
/// axis gaps less half of each size, `(shorter + 2 * longer) / 2`.
pub(super) fn collision_distance(a: (i32, i32), a_size: i32, b: (i32, i32), b_size: i32) -> i32 {
    let half = b_size / 2 + a_size / 2;
    let dx = (b.0.wrapping_sub(a.0).wrapping_abs() - half).max(0);
    let dy = (b.1.wrapping_sub(a.1).wrapping_abs() - half).max(0);
    (if dx <= dy { dx + dy * 2 } else { dy + dx * 2 }) / 2
}

/// The class change of monster `unit` (live index) into `class` in `anim_mode` outside a think;
/// 0 when the change is refused.
pub(super) fn transform_monster_class(ctx: &mut Ctx<'_>, unit: UnitId, class: i32, anim_mode: i32) -> i32 {
    AiView { ctx, unit }.transform(unit, class, anim_mode)
}

/// The number of MonStats rows.
pub(super) fn monstats_count(ctx: &mut Ctx<'_>) -> i32 {
    AiView { ctx, unit: 0 }.monstats_count()
}

/// Test collision in the unit's room from its footprint to a size-2 point.
pub(super) fn collides_to(st: &State, u: &Unit, x: i32, y: i32, mask: u32) -> bool {
    if u.room.is_none() {
        return false;
    }
    let Some(room) = st.map.room_at(u.pos.0, u.pos.1) else { return false };
    crate::path::unit_line_collision(&st.map, Some(room), u.pos, size_x(st, u), (x, y), 2, mask)
}

/// Visit monsters in adjacent-room order, newest link first within each room.
/// A search wholly inside its starting room never visits the neighbors.
/// The caller supplies the per-unit test, including any distance check.
pub(super) fn monster_candidates(st: &State, room: u32, x: i32, y: i32, radius: i32) -> Vec<UnitId> {
    use crate::world::shrines::{check_room_if_in_range, check_room_if_not_in_range};

    let rooms = &st.ai.rooms;
    let search = match rooms.get(&room) {
        Some(origin) if check_room_if_not_in_range(origin.rect, x, y, radius) => origin.near.as_slice(),
        _ => std::slice::from_ref(&room),
    };
    let mut found = Vec::new();
    for &id in search {
        if rooms.get(&id).is_some_and(|r| !check_room_if_in_range(r.rect, x, y, radius)) {
            continue;
        }
        let start = found.len();
        found.extend(st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.room == Some(id)).map(|u| u.id));
        found[start..].sort_by_key(|&unit| std::cmp::Reverse(st.units[unit as usize].room_link));
    }
    found
}

impl AiView<'_, '_> {
    fn st(&self) -> &State {
        self.ctx.st
    }

    /// The skills.txt row of a skill in range.
    fn skill_txt_row(&self, skill: i32) -> Option<&super::combat::SkillRow> {
        self.st().combat.rules.as_ref().and_then(|r| usize::try_from(skill).ok().and_then(|s| r.skills.get(s)))
    }

    /// AI id -> live index.
    fn live(&self, id: UnitId) -> Option<UnitId> {
        if id == 0 || id >= OBJECT_BASE {
            return None;
        }
        ((id as usize) <= self.st().units.len()).then_some(id - 1)
    }

    fn who(&self, id: UnitId) -> Who<'_> {
        if id >= OBJECT_BASE {
            return self.st().ai.objects.get((id - OBJECT_BASE) as usize).map_or(Who::Nothing, Who::Object);
        }
        match self.live(id) {
            Some(i) => Who::Unit(&self.st().units[i as usize]),
            None => Who::Nothing,
        }
    }

    fn arg_unit(&self, args: &[i32], i: usize) -> Option<UnitId> {
        args.get(i).and_then(|&a| self.live(a as UnitId))
    }

    fn set_event_sound(&mut self, unit: UnitId, sound: u16, recipient: Option<UnitId>) {
        // Replacing a sound keeps the first room link and leaves mode updates alone.
        self.ctx.st.ai.sounds.insert(unit, (sound, recipient));
        self.ctx.um(unit).link_for_update();
    }

    /// Return the first selectable corpse in room and link order. Pets also require
    /// a nonblocking corpse they can attack after resolving both units' owners.
    fn nearby_corpse(&mut self, origin: UnitId, radius: i32, pet: Option<UnitId>) -> i32 {
        let center = self.ctx.u(origin);
        let Some(room) = center.room else { return 0 };
        let (x, y) = center.pos;
        for id in self.find_cull_range(room as i32, x, y, radius) {
            let Some(unit) = self.live(id) else { continue };
            if !crate::world::object_effects::is_unit_in_range(self.ctx.u(unit).pos, (x, y), radius)
                || !self.ctx.is_selectable_corpse(unit)
            {
                continue;
            }
            if let Some(attacker) = pet
                && (self.st().class_rules(unit).class.flag2(super::flag::DEAD_COL)
                    || !self.ctx.check_if_can_attack(attacker, unit))
            {
                continue;
            }
            return id as i32;
        }
        0
    }

    /// Shadows consume the handle immediately, before any unit or list changes.
    /// Number the lists by slot across all units, reserving zero for a missing list.
    fn state_list_handle(&self, unit: UnitId, state: u32) -> Option<i32> {
        if state == 0 {
            return None;
        }
        let states = &self.ctx.u(unit).states;
        // Search the active chain before falling back to the inactive chain.
        let slot = states
            .lists
            .iter()
            .rposition(|list| list.state == state && list.flags & crate::item::statlist::lflag::INACTIVE == 0)
            .or_else(|| states.by_state(state))?;
        let offset = slot.checked_mul(self.st().units.len())?;
        i32::try_from(offset.checked_add(ai_id(unit) as usize)?).ok()
    }

    fn state_list(&self, handle: i32) -> Option<&super::StatList> {
        let index = usize::try_from(handle).ok()?.checked_sub(1)?;
        let units = &self.st().units;
        let unit = units.get(index.checked_rem(units.len())?)?;
        unit.states.lists.get(index / units.len())
    }

    /// Standalone areas share one grid across their logical rooms. World room IDs
    /// index the map directly, even where different acts overlap.
    fn collision_room(&self, room: i32) -> Option<usize> {
        let room = usize::try_from(room).ok()?;
        let st = self.st();
        if !st.map_rooms && st.map.rooms.len() == 1 {
            Some(0)
        } else {
            (room < st.map.rooms.len()).then_some(room)
        }
    }

    /// Broadcast through the sender's AI owner. Each recipient gets its own current command.
    fn command_minions(&mut self, unit: UnitId, cmd: [i32; 5]) {
        let Some(owner) = self.ai_owner_unit(unit) else { return };
        for guid in self.minion_guids(owner) {
            if let Some(minion) = AiHost::find_unit(&*self.ctx, UNIT_MONSTER, guid)
                && self.st().units[minion as usize].ai.is_some()
            {
                self.ctx.st.ai.new_cmd(minion, cmd);
            }
        }
    }

    /// Alignment stats store neutral as 1 and good as 2, the reverse of the live values.
    fn stat_alignment(&self, unit: Who<'_>) -> i32 {
        match unit {
            Who::Nothing => 0,
            Who::Object(_) => 2,
            Who::Unit(u) if u.kind > UNIT_MONSTER => 2,
            Who::Unit(u) => match AiHost::alignment(self.ctx, u.id) {
                1 => 2,
                2 => 1,
                _ => 0,
            },
        }
    }

    fn opt(&self, id: Option<UnitId>) -> Option<UnitId> {
        id.and_then(|id| self.live(id))
    }

    /// Derive flags from unit type, class and death state.
    fn derived_flags(&self, unit: &Unit) -> u32 {
        derived_flags(self.st(), unit)
    }

    fn collides_to(&self, unit: UnitId, x: i32, y: i32, mask: u32) -> bool {
        collides_to(self.st(), &self.st().units[unit as usize], x, y, mask)
    }

    /// Scans only need the acting unit's ID and AI record.
    fn scan_monster(&self, unit: UnitId) -> Option<AiMonster> {
        let i = self.live(unit)?;
        let mut m = self.st().units[i as usize].ai.clone()?;
        m.id = unit;
        Some(m)
    }

    /// Count class links from the base class. Return zero outside the table or chain.
    fn chain_index(&self, class: i32) -> i32 {
        let Some(row) = self.monster_row(class) else { return 0 };
        let mut at = i32::from(row.base_id);
        for steps in 0..self.monstats_count() {
            if at == class {
                return steps;
            }
            match self.monster_row(at) {
                Some(next) if next.next_in_class >= 0 => at = i32::from(next.next_in_class),
                _ => return 0,
            }
        }
        0
    }

    fn monster_row(&self, class: i32) -> Option<MonStatsAi> {
        let st = self.st();
        if let Some(rules) = std::iter::once(&st.rules).chain(st.classes.iter()).find(|r| r.class.id == class) {
            return Some(rules.ai.clone());
        }
        st.ai.monstats.as_ref().and_then(|t| t.ai(class)).cloned()
    }

    /// Prefer the current room, then the first nearby room containing the point.
    fn better_room(&self, room: i32, x: i32, y: i32) -> i32 {
        let rooms = &self.st().ai.rooms;
        if rooms.is_empty() {
            // No level rooms installed: the area is one room.
            return room;
        }
        let Some(r) = u32::try_from(room).ok().and_then(|r| rooms.get(&r)) else { return -1 };
        if r.contains(x, y) {
            return room;
        }
        r.near.iter().copied().find(|n| rooms.get(n).is_some_and(|n| n.contains(x, y))).map_or(-1, |n| n as i32)
    }

    /// Active units can be anywhere in the selected room. Inactive lists require an exact
    /// room origin, even when an active room contains the point but has no matching corpse.
    fn dead_catapult_at(&self, room: i32, x: i32, y: i32, class: i32) -> bool {
        let st = self.st();
        let Some(source) = st.ai.rooms.get(&(room as u32)) else { return false };
        if x == 0 || y == 0 || !CATAPULT_CLASSES.contains(&class) {
            return false;
        }
        let act = crate::quest::act_of_level(source.level);
        let target = u32::try_from(self.better_room(room, x, y)).ok().or_else(|| {
            st.ai.room_order.iter().copied().find(|id| {
                st.ai.rooms.get(id).is_some_and(|r| crate::quest::act_of_level(r.level) == act && r.contains(x, y))
            })
        });
        if let Some(target) = target
            && st.units.iter().any(|u| {
                u.kind == UNIT_MONSTER && u.room == Some(target) && u.class_id == class && super::combat::summon::check_for_mode_zero_death(st, u.id)
            })
        {
            return true;
        }
        st.ai.inactive_catapults[usize::from(act)].contains(&([x, y], class))
    }

    /// Probe only the requested point. With a coordinate list, require the point to lie inside the
    /// entry and match its grid index.
    fn probe_spawn(&mut self, room: u32, x: i32, y: i32, class: i32, coord: Option<(i32, [i32; 4])>) -> bool {
        if class < 0 || class >= self.monstats_count() {
            return false;
        }
        let Some(row) = spawn_row(self.st(), class) else { return false };
        let mask = row.collision_mask();
        let Some(rect) = self.st().ai.rooms.get(&room).map(|r| r.rect) else { return false };
        if row.spawn_col == 1 && !(0x102..=0x107).contains(&class) && class != 0x99 {
            return self.find_diagonal_non_collision_coords(room).is_some_and(|(nx, ny)| nx != 0 && ny != 0);
        }
        // Radius zero keeps both offsets at zero. The zero-bound selection draws nothing, leaving
        // three room seed advances.
        if let Some(r) = self.ctx.st.ai.rooms.get_mut(&room) {
            for _ in 0..3 {
                r.seed.draw();
            }
        }
        let [x0, y0, x1, y1] = match coord {
            Some((_, rect)) => rect,
            None => [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]],
        };
        if !(x >= x0 && x < x1 && y >= y0 && y < y1) {
            return false;
        }
        if let Some((index, _)) = coord
            && self.grid_index(room as i32, x, y) != index
        {
            return false;
        }
        if !can_spawn_monster_at(self, class, room as i32, x, y, true) {
            return false;
        }
        let map_room = self.collision_room(room as i32);
        let map = &self.st().map;
        if map.block_all_width(map_room, x, y, i32::from(row.size_x), mask) != 0 {
            return false;
        }
        x != 0 && y != 0
    }

    /// Negative radius probes only the point. Otherwise search rings at multiples of three, choosing
    /// the start from the room seed and visiting eight cells per radius unit clockwise. Accept the
    /// first valid in-room cell, skipping the collision check for flag 0x80.
    pub(super) fn ring_place(&mut self, room: u32, x: i32, y: i32, class: i32, radius: i32, flags: u16) -> Option<(i32, i32)> {
        // The summon rules carry the full MonStats row count where the live AI table is not
        // loaded; the AI's own `monstats_count` stays as it is.
        let count = match self.st().ai.monstats.as_ref() {
            Some(t) => t.len() as i32,
            None => self.st().combat.rules.as_ref().map_or(0, |r| r.summon.monstats_count),
        };
        if class < 0 || class >= count {
            return None;
        }
        let row = spawn_row(self.st(), class)?;
        let mask = row.collision_mask();
        let [x0, y0, w, h] = self.st().ai.rooms.get(&room)?.rect;
        if row.spawn_col == 1 && !(0x102..=0x107).contains(&class) && class != 0x99 {
            return self.find_diagonal_non_collision_coords(room).filter(|&(nx, ny)| nx != 0 && ny != 0);
        }
        let (mut ring, max) = if radius < 0 { (0, 0) } else { (3, radius.wrapping_mul(3)) };
        if ring > max {
            return None;
        }
        while ring <= max {
            let seed = &mut self.ctx.st.ai.rooms.get_mut(&room)?.seed;
            let even = seed.draw() & 1 == 0;
            let (mut off_x, mut off_y) = if even { (seed.draw_below(ring) as i32, ring) } else { (ring, seed.draw_below(ring) as i32) };
            let (mut step_y, mut step_x) = if even { (1, 0) } else { (0, 1) };
            if seed.draw() & 1 != 0 {
                off_x = -off_x;
            }
            if seed.draw() & 1 != 0 {
                off_y = -off_y;
            }
            let (mut cx, mut cy) = (x + off_x, y + off_y);
            let (left, top) = (x - ring, y - ring);
            let (right, bottom) = (left + ring * 2, top + ring * 2);
            for _ in 0..(ring * 8).max(1) {
                if cx == left && cy == top {
                    (step_y, step_x) = (1, 0);
                }
                if cx == right {
                    if cy == top {
                        (step_y, step_x) = (0, 1);
                    }
                    if cy == bottom {
                        (step_y, step_x) = (-1, 0);
                    }
                }
                if cx == left {
                    if cy == bottom {
                        (step_y, step_x) = (0, -1);
                    }
                    if cy == top && cx == right && cy == bottom {
                        (step_y, step_x) = (0, 0);
                    }
                }
                cy += step_x;
                cx += step_y;
                if !(cx >= x0 && cx < x0 + w && cy >= y0 && cy < y0 + h) {
                    continue;
                }
                if !can_spawn_monster_at(self, class, room as i32, cx, cy, true) {
                    continue;
                }
                let map_room = self.collision_room(room as i32);
                let map = &self.st().map;
                if map.block_all_width(map_room, cx, cy, i32::from(row.size_x), mask) == 0 || flags & 0x80 != 0 {
                    return (cx != 0 && cy != 0).then_some((cx, cy));
                }
            }
            ring += 3;
        }
        None
    }

    /// Scan floor tiles cyclically from a seeded index, starting at least at 1 for multiple tiles.
    /// Require flag 2, a monster-free center at tile offset (3, 3) and one cardinal neighbor three
    /// subtiles away clear under mask 0x1C09.
    fn find_diagonal_non_collision_coords(&mut self, room: u32) -> Option<(i32, i32)> {
        let tiles = self.st().ai.floor_tiles.get(&room)?.clone();
        if tiles.is_empty() {
            return None;
        }
        let [x0, y0, _, _] = self.st().ai.rooms.get(&room)?.rect;
        let tile_left = x0 / 5;
        let tile_top = y0 / 5;
        let count = tiles.len();
        let mut start = self.ctx.st.ai.rooms.get_mut(&room)?.seed.draw_below(count as i32) as usize;
        if count > 1 && start == 0 {
            start = 1;
        }
        let stop = if count > 1 { start - 1 } else { usize::MAX };
        let mut idx = start % count;
        for _ in 0..count {
            if idx == stop {
                break;
            }
            let (tx, ty, flags) = tiles[idx];
            if flags & 2 != 0 {
                let nx = (tx + tile_left) * 5 + 3;
                let ny = (ty + tile_top) * 5 + 3;
                let map_room = self.collision_room(room as i32);
                let map = &self.st().map;
                let center_clear = map.cell(map_room, nx, ny).is_some_and(|m| m & COLLIDE_MONSTER == 0);
                if center_clear {
                    for (dx, dy) in DIAGONAL_OFFSETS {
                        let cx = nx + dx;
                        let cy = ny + dy;
                        if map.block_all_width(map_room, cx, cy, 1, 0x1c09) == 0 {
                            return Some((nx, ny));
                        }
                    }
                }
            }
            idx = (idx + 1) % count;
        }
        None
    }

    /// Check whether the point lies strictly inside the squared exclusion distance of any warp or
    /// act spawn.
    fn check_warp_spawn_coords(&self, room: u32, x: i32, y: i32) -> bool {
        let Some(info) = self.st().ai.room_warps.get(&room) else { return false };
        if info.warp_dist_sq <= 0 {
            return false;
        }
        for &(wx, wy) in &info.warps {
            let (dx, dy) = (x - wx, y - wy);
            if dy * dy + dx * dx < info.warp_dist_sq {
                return true;
            }
        }
        if let Some((sx, sy)) = info.act_spawn
            && sx > 0
            && sy > 0
        {
            let (dx, dy) = (x - sx, y - sy);
            if dy * dy + dx * dx < info.warp_dist_sq {
                return true;
            }
        }
        false
    }

    /// Try 20 room-seeded positions within the entry or room. Optionally exclude warps. Require the
    /// entry's grid index and a valid spawn point.
    fn find_random_position(&mut self, room: i32, coords: i32, class: i32, flag: i32) -> Option<(i32, i32)> {
        let room = u32::try_from(room).ok()?;
        let entry = match coords {
            0 => None,
            handle => Some(self.coord_entry(handle)?),
        };
        // Inset the left and top bounds by one subtile.
        let (left, width, top, height) = match entry {
            Some((_, [l, t, r, b])) => (l + 1, r - (l + 1), t + 1, b - (t + 1)),
            None => {
                let [x0, y0, w, h] = self.st().ai.rooms.get(&room)?.rect;
                (x0 + 1, w - 1, y0 + 1, h - 1)
            }
        };
        if width <= 0 || height <= 0 {
            return None;
        }
        for _ in 0..SPAWN_TRIES {
            let seed = &mut self.ctx.st.ai.rooms.get_mut(&room)?.seed;
            let x = seed.draw_below(width) as i32 + left;
            let y = seed.draw_below(height) as i32 + top;
            if flag != 0 && self.check_warp_spawn_coords(room, x, y) {
                continue;
            }
            if let Some((index, _)) = entry
                && self.grid_index(room as i32, x, y) != index
            {
                continue;
            }
            if self.probe_spawn(room, x, y, class, entry) {
                return Some((x, y));
            }
        }
        None
    }

    /// The entry a coord handle names: index and subtile rectangle (room coord list or
    /// registered foreign coord list).
    fn coord_entry(&self, handle: i32) -> Option<(i32, [i32; 4])> {
        if let Some((room, slot)) = coord_from_handle(handle)
            && let Some(entry) = self.st().ai.coord_lists.get(&room).and_then(|l| l.entries.get(slot)).copied()
        {
            return Some(entry);
        }
        self.st().ai.foreign_coords.get(&handle).copied()
    }

    /// Return zero when no coordinate list is installed.
    fn coord_list_at(&self, room: i32, x: i32, y: i32) -> i32 {
        let Ok(room) = u32::try_from(room) else { return 0 };
        let Some(list) = self.st().ai.coord_lists.get(&room) else { return 0 };
        list.slot_at(x, y).map_or(0, |slot| coord_handle(room, slot))
    }

    /// Return zero without a nearby room and -1 for an empty grid cell.
    fn grid_index(&self, room: i32, x: i32, y: i32) -> i32 {
        let Ok(better) = u32::try_from(self.better_room(room, x, y)) else { return 0 };
        let Some(list) = self.st().ai.coord_lists.get(&better) else { return -1 };
        list.slot_at(x, y).and_then(|slot| list.entries.get(slot)).map_or(-1, |&(index, _)| index)
    }

    /// Transform a monster into the requested class and mode.
    fn transform(&mut self, unit: UnitId, class: i32, anim_mode: i32) -> i32 {
        if self.st().units[unit as usize].kind != UNIT_MONSTER {
            return 0;
        }
        let Some(row) = self.monster_row(class) else { return 0 };
        if class >= self.monstats_count() || row.flags[3] & 2 == 0 {
            return 0;
        }
        // A transformation can introduce a class that has never spawned in this area.
        if !self.ctx.ensure_class(class) {
            let frame = self.ctx.st.frame;
            self.ctx.st.events.push(Event::Unported { frame, unit, what: "MonsterTransformMonsterClass without the class rules" });
            return 0;
        }
        // The unit keeps its identity, but the old class's timers must not interrupt
        // the replacement's first animation or act on its new state lists.
        for kind in 0..15 {
            self.ctx.remove_kind(unit, kind);
        }
        let st = &mut *self.ctx.st;
        let rules = super::pick_rules(&st.rules, &st.classes, class);
        let players = st.monster_player_count();
        let room = st.units[unit as usize].room;
        let level = room.and_then(|room| room_level(st, room));
        let area_level = expansion_area_level(st, rules, level);
        let terror = super::terror_stats(st, rules, level, players);
        st.combat.summon.equipment.remove(&unit);
        st.combat.summon.items.remove(&unit);
        st.combat.summon.alignment.remove(&unit);
        st.combat.pal.alignment.remove(&unit);
        let u = &mut st.units[unit as usize];
        // The replacement class owns a fresh stat list, including its state and update bits.
        u.stats.clear();
        u.combat.clear();
        u.velocity_list = 0;
        u.form_run_bonus = 0;
        u.states = Default::default();
        u.spawn_alignment = false;
        u.item_stats.clear();
        u.class_id = class;
        let region = super::level_region(&mut st.level_regions, &mut st.region, level);
        super::init_monster_appearance(u, rules, room.is_some().then_some(region));
        if u.desecrated() != terror.is_some() {
            u.states.toggle_gfx(&rules.states, super::DESECRATED);
        }
        u.terror = terror;
        let level = init_stats(rules, u, players, area_level);
        let stats = rules.ai.clone();
        super::combat::mon_skill::init_skills(st, unit);
        self.ctx.equip_summon_items(None, unit, level, level, true);
        let u = &mut self.ctx.st.units[unit as usize];
        if let Some(ai) = u.ai.as_mut() {
            ai.seed = u.seed.clone();
            ai.class_id = class;
            ai.stats = stats;
            ai.ai = AiGeneral::default();
        }
        // Switch to the requested animation mode.
        self.ctx.change_anim_mode(unit, anim_mode as u32);
        1
    }

    /// NPC quest coordinates, including fresh-game defaults.
    fn quest_parameters(&self, b: B, args: &[i32]) -> (i32, [i32; 2]) {
        match b {
            B::Quest04GetCainPortalCoordinates => match self.st().quests.as_deref().and_then(hooks::cain_portal_coordinates) {
                Some((x, y)) => (1, [x, y]),
                None => (0, [0, 0]),
            },
            B::Quest12GetSummonerCoords => match self.st().quests.as_deref().and_then(a2q4::summoner_coords) {
                Some((x, y)) => (1, [x, y]),
                None => (0, [0, 0]),
            },
            // Cain stays at his current position.
            B::Quest04GetCainPosition => match self.arg_unit(args, 0) {
                Some(u) => {
                    let (x, y) = self.st().units[u as usize].pos;
                    (1, [x, y])
                }
                None => (0, [0, 0]),
            },
            // No quest coordinates are available in the initial state.
            _ => (0, [0, 0]),
        }
    }
}

impl AiHost for AiView<'_, '_> {
    fn state_granted_by(&self, srvdofunc: i32, state: u32) -> bool {
        AiHost::state_granted_by(&*self.ctx, srvdofunc, state)
    }
    fn state_unclaimed(&self, state: u32) -> bool {
        AiHost::state_unclaimed(&*self.ctx, state)
    }
    fn attached_state(&self) -> Option<u32> {
        AiHost::attached_state(&*self.ctx)
    }
    fn frame(&self) -> u32 {
        AiHost::frame(&*self.ctx)
    }
    fn difficulty(&self) -> u8 {
        AiHost::difficulty(&*self.ctx)
    }
    fn native_d2r(&self) -> bool {
        self.st().rules.native_d2r
    }
    fn colossal_status(&self, index: usize) -> ai::ColossalStatus {
        let summit = &self.st().colossal;
        ai::ColossalStatus {
            defeated: 3usize.saturating_sub(summit.living.len()) as u8,
            heal: summit.heal[index],
            summoned: summit.summoned[index],
            survivor: summit.survivor,
        }
    }
    fn colossal_healed(&mut self, index: usize) {
        self.ctx.st.colossal.heal[index] += 1;
    }
    fn colossal_end_burst(&mut self) {
        self.ctx.st.colossal.survivor = false;
    }
    fn colossal_pending(&mut self, index: usize, count: u8) -> u8 {
        std::mem::replace(&mut self.ctx.st.colossal.pending[index], count)
    }
    fn colossal_spirit(&mut self, monster: &mut AiMonster) {
        // The spawn and the next attack roll draw from the same unit seed.
        self.ctx.um(self.unit).seed = monster.seed.clone();
        self.ctx.colossal_spirit(self.unit);
        monster.seed = self.ctx.u(self.unit).seed.clone();
    }
    fn colossal_cast(&mut self, monster: &mut AiMonster, skill: i32, level: i32) {
        self.ctx.um(self.unit).seed = monster.seed.clone();
        self.ctx.colossal_cast(self.unit, skill, level);
        monster.seed = self.ctx.u(self.unit).seed.clone();
    }
    fn generic_pet_target(&mut self, pet: UnitId, owner: UnitId, leash: i32) -> Option<UnitId> {
        use super::combat::skill_sor::distance_to_xy;
        const DEATH_MARK: i32 = 375;
        const VISIBLE_ENEMIES: u32 = 0x8783;
        if self.room_in_town(self.room(pet)?) || self.room_in_town(self.room(owner)?) {
            return None;
        }
        let (pet, owner) = (self.live(pet)?, self.live(owner)?);
        if self.ctx.unit_in_town(pet) || self.ctx.unit_in_town(owner) || self.ctx.u(owner).client.is_none() {
            return None;
        }
        let at = self.ctx.u(pet).pos;
        let origin = self.ctx.u(owner).pos;
        let guid = self.ctx.u(owner).guid;
        let mark = self.skill_txt_row(DEATH_MARK).and_then(|r| u32::try_from(r.auratargetstate).ok());
        let mut best = None;
        // Check hostility, selectability, town and line of sight before ranking even
        // a marked target. Prefer this owner's Death Mark, then the closest enemy.
        self.ctx.apply_area_effect(pet, at, leash, VISIBLE_ENEMIES, false, |ctx, target| {
            let t = ctx.u(target);
            if t.stat(super::stat::HITPOINTS) <= 0 || ctx.mode_zero_death(target)
                || t.kind == UNIT_MONSTER && (ctx.st.class_rules(target).class.flag(super::flag::NPC) || AiHost::alignment(ctx, target) == 2)
                || distance_to_xy(origin, t.pos) > leash
            {
                return false;
            }
            let marked = mark.and_then(|state| t.states.by_state(state)).is_some_and(|i| {
                let list = &t.states.lists[i];
                list.owner_type == UNIT_PLAYER && list.owner_guid == guid && list.skill == DEATH_MARK as u32
            });
            let rank = (!marked, distance_to_xy(at, t.pos));
            if best.is_none_or(|(old, _)| rank < old) {
                best = Some((rank, target));
            }
            true
        });
        best.map(|(_, target)| ai_id(target))
    }
    fn generic_pet_skill(&mut self, pet: UnitId, target: UnitId, skill: i32) -> bool {
        let (Some(pet), Some(target)) = (self.live(pet), self.live(target)) else { return false };
        self.ctx.pet_attack_ready(pet, target, skill)
    }
    fn unit_state(&self, unit: UnitId, state: u32) -> bool {
        self.live(unit).is_some_and(|u| AiHost::unit_state(&*self.ctx, u, state))
    }
    fn attach_class_change_list(&mut self, unit: UnitId, class: i32) {
        let Some(u) = self.live(unit) else { return };
        let monster = self.ctx.um(u);
        let mut list = super::StatList::new(0, 0, monster.kind, monster.guid);
        list.state = ai::STATE_CHANGE_CLASS;
        list.set_stat(ai::STAT_SHORT_PARAM1, class, 0);
        monster.states.attach(list);
    }
    fn unit_type(&self, unit: UnitId) -> u32 {
        match self.who(unit) {
            Who::Unit(u) => u.kind,
            Who::Object(_) => UNIT_OBJECT,
            Who::Nothing => 6,
        }
    }
    fn monster_component(&self, unit: UnitId, index: usize) -> u8 {
        match self.who(unit) {
            Who::Unit(u) if u.kind == UNIT_MONSTER => u.components.get(index).copied().unwrap_or(0),
            _ => 0,
        }
    }
    fn unit_act(&self, unit: UnitId) -> u8 {
        let st = self.st();
        if !st.map.room_acts.is_empty() {
            return self.room(unit).map_or(0, |r| st.map.room_act(r as usize));
        }
        0
    }
    fn unit_mode(&self, unit: UnitId) -> u32 {
        match self.who(unit) {
            Who::Unit(u) => u.mode,
            Who::Object(o) => o.mode,
            Who::Nothing => 0,
        }
    }
    fn position(&self, unit: UnitId) -> (i32, i32) {
        match self.who(unit) {
            Who::Unit(u) => u.pos,
            Who::Object(o) => o.pos,
            Who::Nothing => (0, 0),
        }
    }
    fn unit_size_x(&self, unit: UnitId) -> i32 {
        match self.who(unit) {
            Who::Unit(u) => size_x(self.st(), u),
            Who::Object(o) => o.size_x,
            Who::Nothing => 0,
        }
    }
    fn room(&self, unit: UnitId) -> Option<u32> {
        match self.who(unit) {
            Who::Unit(u) => u.room,
            Who::Object(o) => o.room,
            Who::Nothing => None,
        }
    }
    fn room_level(&self, room: u32) -> i32 {
        self.st().ai.rooms.get(&room).map_or_else(|| AiHost::room_level(&*self.ctx, room), |r| r.level)
    }
    fn room_los_draw(&self, room: u32) -> bool {
        AiHost::room_los_draw(&*self.ctx, room)
    }
    fn spawn_vision(&self, unit: UnitId) -> Option<ai::SpawnVision> {
        self.st().units[self.live(unit)? as usize].ai.as_ref()?.vision.clone()
    }
    fn room_in_town(&self, room: u32) -> bool {
        self.st().ai.rooms.get(&room).is_some_and(|r| r.town)
    }
    fn adjacent_rooms(&self, room: u32) -> Vec<u32> {
        self.st().ai.rooms.get(&room).map_or_else(|| vec![room], |r| r.near.clone())
    }
    fn room_last_dead(&self, room: u32) -> [u32; 4] {
        AiHost::room_last_dead(&*self.ctx, room)
    }
    fn level_mon_spc_walk(&self, level: i32) -> u8 {
        self.st().ai.spc_walk.get(&level).copied().unwrap_or(0)
    }
    fn find_unit(&self, kind: u32, guid: u32) -> Option<UnitId> {
        if kind == UNIT_OBJECT {
            return self.st().ai.objects.iter().position(|o| o.guid == guid).map(|k| OBJECT_BASE + k as UnitId);
        }
        AiHost::find_unit(&*self.ctx, kind, guid).map(ai_id)
    }
    fn is_dead(&self, unit: UnitId) -> bool {
        self.live(unit).is_some_and(|u| AiHost::is_dead(&*self.ctx, u))
    }
    fn alignment(&self, unit: UnitId) -> i32 {
        // Objects default to neutral.
        self.live(unit).map_or(2, |u| AiHost::alignment(self.ctx, u))
    }
    fn unit_node_chain(&self, table: usize) -> Vec<UnitId> {
        if table >= 8 {
            // Remove targeting nodes when death starts.
            let st = self.st();
            return st.ai.tables.get(table - 8).map_or_else(Vec::new, |t| {
                t.iter()
                    .copied()
                    .filter(|&u| !st.units[u as usize].dead())
                    .filter(|&u| {
                        st.map.active_act.is_none()
                            || st.map.room_acts.is_empty()
                            || st.units[u as usize]
                                .room
                                .is_some_and(|r| st.map.room_act(r as usize) == st.map.active_act.unwrap())
                    })
                    .map(ai_id)
                    .collect()
            });
        }
        AiHost::unit_node_chain(&*self.ctx, table).into_iter().map(ai_id).collect()
    }
    fn collision_blocks(&self, unit: UnitId, other: UnitId, mask: u32) -> bool {
        match (self.live(unit), self.live(other)) {
            (Some(a), Some(b)) => AiHost::collision_blocks(&*self.ctx, a, b, mask),
            _ => false,
        }
    }
    fn in_melee_range(&self, unit: UnitId, target: UnitId) -> bool {
        match (self.live(unit), self.live(target)) {
            (Some(a), Some(b)) => AiHost::in_melee_range(&*self.ctx, a, b),
            _ => false,
        }
    }
    fn collision_pattern(&self, unit: UnitId) -> u32 {
        self.live(unit).map_or(0, |u| AiHost::collision_pattern(&*self.ctx, u))
    }
    fn block_player(&self, room: Option<u32>, x: i32, y: i32, pattern: u32, mask: u32) -> bool {
        AiHost::block_player(&*self.ctx, room, x, y, pattern, mask)
    }
    fn path_collision_flags(&mut self, unit: UnitId) -> u32 {
        self.live(unit).map_or(0, |u| AiHost::path_collision_flags(self.ctx, u))
    }
    fn ai_state(&self, unit: UnitId) -> i32 {
        self.live(unit).map_or(0, |u| AiHost::ai_state(&*self.ctx, u))
    }
    fn check_monster_type(&self, unit: UnitId, kind: u16) -> bool {
        self.live(unit).is_some_and(|u| Ctx::check_monster_type(&*self.ctx, u, kind))
    }
    fn unit_is_marked_boss(&self, unit: UnitId) -> bool {
        self.live(unit).is_some_and(|u| self.ctx.marked_boss(u))
    }
    fn can_hit_target(&self, unit: UnitId, target: UnitId) -> bool {
        // Accept a clear line to the target or either side point.
        let Some(u) = self.live(unit) else { return false };
        if self.live(target).is_none() {
            return false;
        }
        hit_test_points(self, unit, target).iter().any(|&(x, y)| !self.collides_to(u, x, y, HIT_TEST_MASK))
    }
    fn ai_owner_unit(&self, unit: UnitId) -> Option<UnitId> {
        self.live(unit).and_then(|u| AiHost::ai_owner_unit(&*self.ctx, u)).map(ai_id)
    }
    fn unit_owner(&self, unit: UnitId) -> Option<UnitId> {
        self.live(unit).and_then(|u| AiHost::unit_owner(&*self.ctx, u)).map(ai_id)
    }
    fn ai_cmd(&self, unit: UnitId) -> Option<[i32; 5]> {
        let (ring, cur) = self.st().ai.cmds.get(&self.live(unit)?)?;
        ring.get(*cur).copied()
    }
    fn find_switch_ai_target(&mut self, _unit: UnitId, _need_los: bool) -> Option<(UnitId, i32)> {
        None
    }
    fn validate_switch_target(&mut self, _: UnitId, _: &mut Option<UnitId>, _: &mut i32, _: UnitId, _: i32) -> bool {
        false
    }
    fn threat_scan(&mut self, _unit: UnitId, _need_los: bool) -> (Option<UnitId>, i32) {
        (None, 0)
    }
    fn los_alternative(&mut self, unit: UnitId, target: UnitId) -> Option<(UnitId, i32)> {
        // Start the collision scan with the target as fallback and no best candidate.
        let mut m = self.scan_monster(unit)?;
        let mut w: Scan = [0; 10];
        w[1] = FAR;
        w[2] = target as i32;
        for_each(self, &mut m, &mut w, None, 0xb);
        (w[0] != 0).then_some((w[0] as UnitId, w[1]))
    }
    fn nearest_door(&mut self, unit: UnitId, radius: u32) -> Option<UnitId> {
        // Limit the nearest door search to the supplied radius.
        let mut m = self.scan_monster(unit)?;
        let mut w: Scan = [0; 10];
        w[1] = radius as i32;
        for_each(self, &mut m, &mut w, None, 8);
        (w[0] != 0).then_some(w[0] as UnitId)
    }
    fn object_monster_ok(&self, object: UnitId) -> bool {
        matches!(self.who(object), Who::Object(o) if o.monster_ok)
    }
    fn interact(&mut self, unit: UnitId, _kind: u32, object: UnitId) {
        // Require monster interaction permission and range. Queue the operation and clear door
        // collision when opening a closed door.
        let Some(live_unit) = self.live(unit) else { return };
        if object < OBJECT_BASE {
            return;
        }
        let idx = (object - OBJECT_BASE) as usize;
        let Some(obj) = self.st().ai.objects.get(idx).cloned() else { return };
        if self.st().units[live_unit as usize].kind == UNIT_MONSTER && !obj.monster_ok {
            return;
        }
        let upos = self.st().units[live_unit as usize].pos;
        if (upos.0 - obj.pos.0).abs() > 3 || (upos.1 - obj.pos.1).abs() > 3 {
            return;
        }
        self.ctx.st.combat.summon.object_operates.push((live_unit, obj.guid));
        if obj.is_door && obj.mode == 0 {
            self.ctx.st.ai.objects[idx].mode = 1;
            if let Some(cell) = self.ctx.st.map.cell_at_mut(obj.pos.0, obj.pos.1) {
                *cell &= !COLLIDE_DOOR;
            }
        }
    }
    fn boss_emergency_teleport(&mut self, _monster: &mut AiMonster, _param: &AiParam) -> bool {
        false
    }
    fn remove_timers(&mut self, unit: UnitId, kind: u32) {
        if let Some(u) = self.live(unit) {
            AiHost::remove_timers(&mut *self.ctx, u, kind);
        }
    }
    fn set_event(&mut self, unit: UnitId, kind: u32, frame: u32) {
        if let Some(u) = self.live(unit) {
            AiHost::set_event(self.ctx, u, kind, frame);
        }
    }
    fn transition(&mut self, monster: &mut AiMonster, change: ModeChange, reset: bool) -> i32 {
        let Some(unit) = self.live(monster.id) else { return 0 };
        let id = monster.id;
        // A walk to a portal follows the object even when the path ends short of it.
        let change = match change.target.map(|t| self.who(t)) {
            Some(Who::Object(o)) if !o.is_door && matches!(change.mode, ai::mode::WALK | ai::mode::RUN) => change,
            Some(Who::Object(o)) => ModeChange { target: None, x: o.pos.0, y: o.pos.1, ..change },
            _ => ModeChange { target: self.opt(change.target), ..change },
        };
        monster.id = unit;
        let result = AiHost::transition(&mut *self.ctx, monster, change, reset);
        monster.id = id;
        result
    }
    fn transition_unit(&mut self, unit: UnitId, change: ModeChange, reset: bool) -> i32 {
        let Some(unit) = self.live(unit) else { return 0 };
        let change = ModeChange { target: self.opt(change.target), ..change };
        self.ctx.lifecycle_transition(unit, change, reset)
    }
    fn transform_self(&mut self, monster: &mut AiMonster, class: i32, mode: i32) {
        let Some(unit) = self.live(monster.id) else { return };
        // Appearance and life rolls advance the same seed as the ongoing decision.
        self.ctx.um(unit).seed = monster.seed.clone();
        self.call(B::MonsterTransformMonsterClass, &[monster.id as i32, class, mode]);
        monster.seed = self.ctx.u(unit).seed.clone();
    }
    fn server_kill_monster(&mut self, monster: &mut AiMonster, attacker: Option<UnitId>) {
        let Some(unit) = self.live(monster.id) else { return };
        // Death can consume the acting monster's seed. A caller that continues planning
        // must also see the new mode before the decision is written back.
        self.ctx.um(unit).seed = monster.seed.clone();
        self.ctx.mon_sync_flag_in(unit, monster.flags);
        self.call(B::ServerKillMonster, &[monster.id as i32, crate::monster::ai_move::arg(attacker), 1]);
        monster.flags = self.ctx.mon_sync_flag_out(unit, monster.flags);
        monster.seed = self.ctx.u(unit).seed.clone();
        monster.mode = self.ctx.u(unit).mode;
    }
    fn set_step_num(&mut self, unit: UnitId, steps: u8) {
        if let Some(u) = self.live(unit) {
            AiHost::set_step_num(&mut *self.ctx, u, steps);
        }
    }
    fn set_path_overrides(&mut self, unit: UnitId, path_type: i32, velocity: i32, steps: u8) {
        if let Some(u) = self.live(unit) {
            AiHost::set_path_overrides(&mut *self.ctx, u, path_type, velocity, steps);
        }
    }
    fn reset_path_overrides(&mut self, unit: UnitId) {
        if let Some(u) = self.live(unit) {
            AiHost::reset_path_overrides(&mut *self.ctx, u);
        }
    }
    fn walk_towards_unit_offset(&mut self, unit: UnitId, target: Option<UnitId>, offset: u8, flag: i32) -> i32 {
        let Some(u) = self.live(unit) else { return 0 };
        let target = self.opt(target);
        AiHost::walk_towards_unit_offset(&mut *self.ctx, u, target, offset, flag)
    }
    fn free_ai(&mut self, unit: UnitId) {
        // Remove the current command and select its successor.
        let Some(u) = self.live(unit) else { return };
        if let Some((ring, cur)) = self.ctx.st.ai.cmds.get_mut(&u)
            && *cur < ring.len()
        {
            ring.remove(*cur);
            if *cur >= ring.len() {
                *cur = 0;
            }
        }
    }
    fn attach_event_sound(&mut self, unit: UnitId, sound: u32) {
        if let Some(u) = self.live(unit) {
            self.set_event_sound(u, sound as u16, None);
        }
    }
    fn minion_guids(&self, unit: UnitId) -> Vec<u32> {
        let Some(owner) = self.live(unit) else { return Vec::new() };
        let u = &self.st().units[owner as usize];
        if u.kind != UNIT_MONSTER || u.ai.is_none() {
            return Vec::new();
        }
        self.st().combat.summon.minions.get(&owner).cloned().unwrap_or_default()
    }
    fn create_minion(&mut self, unit: UnitId, cmd_id: i32) {
        self.command_minions(unit, [cmd_id, 0, 0, 0, 0]);
    }
    fn create_ai_cmd(&mut self, unit: UnitId, cmd_id: i32) {
        if let Some(u) = self.live(unit) {
            self.ctx.st.ai.new_cmd(u, [cmd_id, 0, 0, 0, 0]);
        }
    }

    fn call(&mut self, b: B, args: &[i32]) -> i32 {
        #[cfg(test)]
        self.ctx.st.ai.calls.push((b, args.to_vec()));
        let arg = |i: usize| args.get(i).copied().unwrap_or(0);
        match b {
            B::GetPlayerUniqueId => {
                let Some(id) = self.arg_unit(args, 0) else { return 0 };
                let player = self.ctx.u(id);
                match player.client.and_then(|client| self.st().ai.player_portals.get(&client)) {
                    Some(&(owner, guid)) if player.kind == UNIT_PLAYER && player.guid == owner => guid as i32,
                    _ => 0,
                }
            }
            B::EventGetTimerFrame => {
                let Some(unit) = self.arg_unit(args, 0) else { return 0 };
                let Some(kind) = args.get(1).and_then(|&k| u8::try_from(k).ok()) else { return 0 };
                self.ctx.timers.pending(super::family(self.ctx.u(unit).kind), unit, kind)
            }
            B::EventRemoveUnitTimersByType => {
                if let [id, kind, filter] = *args
                    && let Some(unit) = self.live(id as UnitId)
                    && let Ok(kind) = u8::try_from(kind)
                {
                    // A zero filter cancels every timer of this kind on the unit.
                    self.ctx.remove_kind_arg(unit, kind, filter);
                }
                0
            }
            B::CreateMinion => {
                self.command_minions(arg(0) as UnitId, std::array::from_fn(|i| arg(i + 1)));
                0
            }
            B::CreateAiCmdAndFill => {
                if let Some(u) = self.arg_unit(args, 0)
                    && self.st().units[u as usize].kind == UNIT_MONSTER
                {
                    self.ctx.st.ai.new_cmd(u, std::array::from_fn(|i| arg(i + 1)));
                }
                0
            }
            B::AiCreateCmdIfNotExists => {
                if let Some(u) = self.arg_unit(args, 0)
                    && self.st().ai.find_cmd_index(u, arg(1)).is_none()
                {
                    self.ctx.st.ai.new_cmd(u, [arg(1), 0, 0, 0, 0]);
                }
                0
            }
            B::ResetAiGeneralStrc => {
                if let Some(u) = self.arg_unit(args, 0) {
                    self.ctx.st.ai.cmds.remove(&u);
                }
                0
            }
            B::SetAiArgument => {
                if let Some(u) = self.arg_unit(args, 0)
                    && self.ctx.u(u).kind == UNIT_MONSTER
                    && let Some(monster) = self.ctx.um(u).ai.as_mut()
                {
                    monster.ai.set_argument(arg(1), arg(2));
                }
                0
            }
            B::ServerKillMonster => {
                if let Some(victim) = self.arg_unit(args, 0)
                    && self.ctx.u(victim).kind == UNIT_MONSTER
                {
                    let attacker = self.arg_unit(args, 1);
                    self.ctx.kill_monster_by(victim, attacker, arg(2) != 0);
                }
                0
            }
            // Skill level gates the search. Neither it nor the skill ID changes the radius.
            B::SkillsFindNearbyCorpse => match (self.arg_unit(args, 0), self.arg_unit(args, 1)) {
                (Some(_), Some(target)) if arg(3) > 0 => self.nearby_corpse(target, 10, None),
                _ => 0,
            },
            // The supplied owner is unused. The pet is both search center and attacker.
            B::EnemySkillFindNearbyCorpse => match self.arg_unit(args, 0) {
                Some(pet) => self.nearby_corpse(pet, arg(2), Some(pet)),
                None => 0,
            },
            B::UnitsCheckIfCanAttackTarget => match (self.arg_unit(args, 0), self.arg_unit(args, 1)) {
                (Some(a), Some(d)) => i32::from(HitHost::can_attack(self.ctx, a, d)),
                _ => 0,
            },
            B::TestCollisionByCoordinates => {
                self.arg_unit(args, 0).map_or(0, |u| i32::from(self.collides_to(u, arg(1), arg(2), arg(3) as u32)))
            }
            B::TestIfMonsterCanHitTarget => {
                let target = (arg(1) != 0).then_some(arg(1) as UnitId);
                i32::from(test_if_monster_can_hit_target(self, arg(0) as UnitId, target))
            }
            // Prison placement can be centered on a player or on a stationary portal.
            // Resolve the center before converting AI arguments to live unit indices.
            B::MonsterSpawnPredefinedAtUnit => {
                let Ok(room) = u32::try_from(arg(0)) else { return 0 };
                let pos = match self.who(arg(3) as UnitId) {
                    Who::Unit(u) => u.pos,
                    Who::Object(o) => o.pos,
                    Who::Nothing => return 0,
                };
                i32::from(self.ctx.mon_spawn_predefined(self.unit, room, pos, arg(4), arg(5) as u16))
            }
            B::IsDoor => i32::from(matches!(self.who(arg(0) as UnitId), Who::Object(o) if o.is_door)),
            B::ToggleHasPortalFlagRoom => {
                let [room, reset] = *args else { return 0 };
                let Ok(room) = u32::try_from(room) else { return 0 };
                if !self.st().ai.rooms.contains_key(&room) && room as usize >= self.st().map.rooms.len() {
                    return 0;
                }
                // The second argument requests a reset. Zero marks the room as holding a portal.
                let on = reset == 0;
                let rooms = &mut self.ctx.st.combat.extra.portal_rooms;
                if on {
                    rooms.insert(room as usize);
                } else {
                    rooms.remove(&(room as usize));
                }
                if let Some(quests) = self.ctx.st.quests.as_deref_mut() {
                    quests.request(crate::quest::Request::RoomPortalFlag { room, on });
                }
                0
            }
            B::RoomIsRoomInTown => i32::from(u32::try_from(arg(0)).is_ok_and(|r| self.room_in_town(r))),
            B::RoomFindBetterNearbyRoom => self.better_room(arg(0), arg(1), arg(2)),
            B::RoomGetCoordListFromSubtilePos => self.coord_list_at(arg(0), arg(1), arg(2)),
            B::GetGridIndex => self.grid_index(arg(0), arg(1), arg(2)),
            B::CheckCollisionBlockPlayerMissile => {
                let room = self.collision_room(arg(0));
                i32::from(self.st().map.cell_mask_or_blocked(room, arg(1), arg(2), arg(3) as u16))
            }
            B::RemoveCollision => {
                // Takeoff clears only the center, leaving the arms of the footprint intact.
                let room = self.collision_room(arg(0));
                self.ctx.st.map.remove_width(room, arg(1), arg(2), 1, arg(3) as u16);
                0
            }
            B::AddCollisionType => {
                let room = self.collision_room(arg(0));
                self.ctx.st.map.add_type(room, arg(1), arg(2), arg(3), arg(4) as u16);
                0
            }
            B::PathSetUnitCollisionPattern | B::PathSetMoveTestCollisionMask => {
                // Changing the path fields does not restamp the current footprint.
                if let Some(u) = self.arg_unit(args, 0)
                    && let Some(path) = self.ctx.um(u).path.dynamic.as_mut()
                {
                    if b == B::PathSetUnitCollisionPattern {
                        path.collision_pattern = arg(1);
                    } else {
                        path.move_test_mask = arg(1) as u16;
                    }
                }
                0
            }
            B::CheckCollisionBlockAllWidth => {
                let room = self.collision_room(arg(0));
                let map = &self.st().map;
                i32::from(map.block_all_width(room, arg(1), arg(2), arg(3), arg(4) as u16))
            }
            B::StatsGetAlignment => self.stat_alignment(self.who(arg(0) as UnitId)),
            B::MonsterIsMonsterUndead => i32::from(
                self.arg_unit(args, 0).is_some_and(|u| HitHost::is_undead(self.ctx, u)),
            ),
            B::CheckMonsterType => i32::from(self.check_monster_type(arg(0) as UnitId, arg(1) as u16)),
            B::MonstersCheckMonStatFlag0xcBit7 => match self.who(arg(0) as UnitId) {
                Who::Unit(u) if u.kind == UNIT_MONSTER => self.monster_row(u.class_id).map_or(0, |r| i32::from(r.flags[0] & 0x80)),
                _ => 0,
            },
            // Corpse eligibility and progressive charges follow active states, including
            // states with no timed stat list attached.
            B::StatesHasUdeadFlagState => i32::from(
                self.arg_unit(args, 0)
                    .is_some_and(|u| self.ctx.u(u).airborne || self.ctx.has_udead_state(u)),
            ),
            B::StatesHasHideFlagState | B::StatesHasPgsvFlagState => {
                let bit = if b == B::StatesHasHideFlagState {
                    super::states::flag::HIDE
                } else {
                    super::states::flag::PGSV
                };
                i32::from(self.arg_unit(args, 0).is_some_and(|u| self.ctx.any_state_flag(u, bit)))
            }
            // A unit is its own ally. Otherwise match hostile pairs or friendly pairs.
            B::IsAllyOf => match (self.who(arg(0) as UnitId), self.who(arg(1) as UnitId)) {
                (Who::Nothing, _) | (_, Who::Nothing) => 0,
                _ if arg(0) == arg(1) => 1,
                (a, b) => match (self.stat_alignment(a), self.stat_alignment(b)) {
                    (0, 0) | (2, 2) => 1,
                    _ => 0,
                },
            },
            // AI reads only the difficulty. The monster carries its MonStats row, and
            // neither the room nor the player-count multipliers affect this field.
            B::MonsterInitLevelDifficultyScaling => match self.who(arg(1) as UnitId) {
                Who::Unit(u) if u.kind == UNIT_MONSTER && u.ai.is_some() => {
                    if self.difficulty() >= 3 {
                        self.ctx.st.rules.difficulty = 2;
                    }
                    i32::from(self.difficulty())
                }
                _ => 0,
            },
            B::RoomGetLevelIdFromRoom => u32::try_from(arg(0)).ok().and_then(|room| room_level(self.st(), room)).unwrap_or(0),
            B::GetActNoFromLevelNumber => {
                let level = arg(0);
                if level < 0x400 { i32::from(crate::quest::act_of_level(level)) } else { 0 }
            }
            // A spawner uses the area assigned at creation even after moving across a level boundary.
            B::GetMonsterArea => self.arg_unit(args, 0)
                .map(|unit| self.ctx.u(unit))
                .filter(|unit| unit.kind == UNIT_MONSTER)
                .and_then(|unit| unit.level)
                .unwrap_or(0),
            B::GetQuestState => {
                let Some(player) = self.arg_unit(args, 0).map(|id| self.ctx.u(id)).filter(|u| u.kind == UNIT_PLAYER) else { return 0 };
                let Some(quests) = self.st().quests.as_ref() else { return 0 };
                let Some(index) = player.client.and_then(|client| quests.player_by_client(client)) else { return 0 };
                let record = &quests.players[index].record;
                let (quest, bit) = (arg(1) as usize, arg(2) as u32);
                i32::from(bit < u16::BITS && record.get(quest).is_some_and(|word| word >> bit & 1 != 0))
            }
            B::GetMonsterBaseId => {
                let class = arg(1);
                u32::try_from(arg(0)).ok()
                    .and_then(|room| room_level(self.st(), room))
                    .and_then(|level| self.st().ai.level_bases.get(&(level, class)))
                    .copied()
                    .unwrap_or(class)
            }
            B::MonsterTablesGetUpgradeDataByMonStatsId => self.chain_index(arg(0)),
            B::TableMonStatsGetBaseId => match self.who(arg(0) as UnitId) {
                Who::Unit(u) if u.kind == UNIT_MONSTER => self.monster_row(u.class_id).map_or(-1, |r| i32::from(r.base_id)),
                _ => -1,
            },
            B::AddNodeToTable => {
                let table = arg(2);
                if let Some(u) = self.arg_unit(args, 0)
                    && matches!(table, 8 | 9)
                    && matches!(self.st().units[u as usize].kind, UNIT_PLAYER | UNIT_MONSTER)
                    && self.node_table_index(arg(0) as UnitId) == NO_NODE_TABLE
                {
                    let ext = &mut self.ctx.st.ai;
                    ext.tables[(table - 8) as usize].insert(0, u);
                    ext.node.insert(u, table);
                }
                0
            }
            // Queue the 0xA4 preload message and link the unit for room updates.
            B::ServerUnitQueuePacket0xA4 => {
                if let Some(u) = self.arg_unit(args, 0) {
                    self.ctx.queue_message(u, crate::monster::unit_queue::QueuedMsg::Precache { class_id: arg(1) });
                }
                0
            }
            B::SetupUpdateEventAttachEventSound => {
                if let Some(u) = self.arg_unit(args, 0) {
                    let update = self.arg_unit(args, 2);
                    self.set_event_sound(u, arg(1) as u16, update);
                }
                0
            }
            B::GetTargetEx => {
                let Some(u) = self.arg_unit(args, 0) else { return 0 };
                if let Some(id) = self.ctx.get_target_ex(u) {
                    return ai_id(id) as i32;
                }
                let target = self.ctx.u(u).path.dynamic.as_ref().and_then(|p| p.target_unit);
                target.filter(|t| t.kind == crate::path::UnitKind::Object)
                    .and_then(|t| self.find_unit(UNIT_OBJECT, t.id)).unwrap_or(0) as i32
            }
            B::GetXSP1 | B::GetYSP1 | B::GetXSP3 | B::GetYSP3 | B::UpdateDirection => {
                let Some(u) = self.arg_unit(args, 0) else { return 0 };
                let path = &self.ctx.u(u).path;
                let (sp1, sp3, requested) = match path.dynamic.as_deref() {
                    Some(p) => (p.target, p.saved_target, p.new_direction),
                    None => (path.walk_target, path.walk_saved_target, path.walk_new_direction),
                };
                match b {
                    B::GetXSP1 => i32::from(sp1[0]),
                    B::GetYSP1 => i32::from(sp1[1]),
                    B::GetXSP3 => i32::from(sp3[0]),
                    B::GetYSP3 => i32::from(sp3[1]),
                    _ => i32::from(requested),
                }
            }
            B::GetPathType | B::GetTargetUnit | B::GetPathPointsSize => {
                let Some(u) = self.arg_unit(args, 0) else { return 0 };
                let Some(path) = self.ctx.u(u).path.dynamic.as_ref() else { return 0 };
                match b {
                    B::GetPathType => path.path_type,
                    B::GetTargetUnit => path.target_unit.map_or(0, |t| match t.kind {
                        crate::path::UnitKind::Object => self.find_unit(UNIT_OBJECT, t.id).unwrap_or(0) as i32,
                        _ => ai_id(t.id) as i32,
                    }),
                    _ => path.points,
                }
            }
            B::SetTarget | B::SetTargetUnitForDynamicUnit => {
                let target = self.arg_unit(args, 1).and_then(|id| self.ctx.u(id).path_target_ref());
                if let Some(u) = self.arg_unit(args, 0)
                    && let Some(path) = self.ctx.um(u).path.dynamic.as_mut()
                {
                    path.set_target(target);
                }
                0
            }
            B::SetSP1 | B::PathSetPathType => {
                if let Some(u) = self.arg_unit(args, 0)
                    && let Some(path) = self.ctx.um(u).path.dynamic.as_mut()
                {
                    if b == B::SetSP1 {
                        path.set_sp1(arg(1) as u16, arg(2) as u16);
                    } else {
                        path.set_path_type(arg(1));
                    }
                }
                0
            }
            B::PathCalculatePath => {
                let Some(u) = self.arg_unit(args, 0) else { return 0 };
                if self.ctx.u(u).path.dynamic.is_none() {
                    return 0;
                }
                // A probe uses one search with the current step limit, without movement retries.
                super::with_dynamic_path(self.ctx.st, u, |path, env| path.calculate_path(env, arg(2) != 0))
            }
            B::GetDirectionToCoords => {
                let from = AiHost::position(self, arg(0) as UnitId);
                i32::from(super::direction_to(from, (arg(1), arg(2))))
            }
            B::PathSetNewDirection | B::SetDirectionAndNewDirection => {
                if let Some(u) = self.arg_unit(args, 0)
                    && let Some(path) = self.ctx.um(u).path.dynamic.as_mut()
                {
                    // Traps snap immediately. Town animations only request a turn.
                    if b == B::SetDirectionAndNewDirection {
                        path.set_direction_and_new(arg(1) as u8);
                    } else {
                        path.set_direction(arg(1) as u8);
                    }
                }
                0
            }
            // Subtract half the unit widths from the axis gaps and add half the shorter gap to the
            // longer one.
            B::GetCollisionDistance => match (self.who(arg(0) as UnitId), self.who(arg(1) as UnitId)) {
                (Who::Nothing, _) | (_, Who::Nothing) => 0,
                _ => {
                    let (a, b) = (arg(0) as UnitId, arg(1) as UnitId);
                    collision_distance(AiHost::position(self, a), self.unit_size_x(a), AiHost::position(self, b), self.unit_size_x(b))
                }
            },
            // Distance to a point.
            B::GetDistanceToXY => match self.who(arg(0) as UnitId) {
                Who::Nothing => 0,
                _ => {
                    let (ux, uy) = AiHost::position(self, arg(0) as UnitId);
                    let dx = arg(1).wrapping_sub(ux).wrapping_abs().max(0);
                    let dy = arg(2).wrapping_sub(uy).wrapping_abs().max(0);
                    (if dx > dy { dy + dx * 2 } else { dx + dy * 2 }) / 2
                }
            },
            B::StatsGetCurrentStat => {
                let id = super::combat::layer(arg(2), arg(1) as u32);
                self.arg_unit(args, 0).map_or(0, |u| self.ctx.u(u).stat(id))
            }
            // Shadows compare the target's GUID against the owner's pet lists.
            B::GetOwnersPetType => match self.arg_unit(args, 0) {
                Some(owner) if self.ctx.u(owner).kind == UNIT_PLAYER => self.st().combat.summon.owners_pet_type(owner, arg(1) as u32),
                _ => 0,
            },
            // The cast roll uses whole mana before the minimum casting cost applies.
            B::SkillsCalculateManaCostShifted => self.skill_txt_row(arg(0)).map_or(0, |row| {
                (super::combat::skills::mana_cost(row, arg(1)) >> 8).max(0)
            }),
            B::GetStatsByState => self.arg_unit(args, 0).and_then(|u| self.state_list_handle(u, arg(1) as u32)).unwrap_or(0),
            B::StatListGetBaseStatValue => {
                let Some(list) = self.state_list(arg(0)) else { return 0 };
                if arg(1) as usize >= self.st().rules.states.stats.len() {
                    return 0;
                }
                let key = crate::item::statlist::key(arg(1) as u32, arg(2) as u32);
                list.stats.binary_search_by_key(&key, |(k, _)| *k).map_or(0, |i| list.stats[i].1)
            }
            B::StatListGetMaxLifeFromUnit => self.arg_unit(args, 0).map_or(0, |u| self.ctx.u(u).stat(super::stat::MAXHP)),
            B::StatListGetMaxManaFromUnit => self.arg_unit(args, 0).map_or(0, |u| self.ctx.u(u).stat(super::combat::cstat::MAXMANA)),
            // Both succubus handlers only test whether a matching list is attached.
            B::GetStatsByFlags => i32::from(
                self.arg_unit(args, 0).is_some_and(|u| self.ctx.u(u).states.by_flags(arg(1) as u32).is_some()),
            ),
            B::SetOverlay => {
                // Both AI callers use layer zero. A spawner targets its new minion.
                if let Some(unit) = self.arg_unit(args, 0) {
                    self.ctx.set_unit_overlay(unit, arg(1));
                }
                0
            }
            B::StatListSetUnitStat => {
                let Some(u) = self.arg_unit(args, 0) else { return 0 };
                let id = super::combat::layer(arg(3), arg(1) as u32);
                let value = arg(2);
                // Replace only the base entry. Current reads still include attached bonuses.
                let unit = self.ctx.um(u);
                if unit.stats.get(&id).copied().unwrap_or(0) == value {
                    return 0;
                }
                if value == 0 {
                    unit.stats.remove(&id);
                } else {
                    unit.set(id, value);
                }
                0
            }
            B::StatListAddUnitStat => {
                let delta = arg(2);
                if delta != 0 && let Some(u) = self.arg_unit(args, 0) {
                    // Add to the base list so attached bonuses count only once in the current value.
                    let id = super::combat::layer(arg(3), arg(1) as u32);
                    let stats = &mut self.ctx.um(u).stats;
                    let value = stats.get(&id).copied().unwrap_or(0).wrapping_add(delta);
                    if value == 0 {
                        stats.remove(&id);
                    } else {
                        stats.insert(id, value);
                    }
                }
                0
            }
            // Calculate life percentage after dropping the fractional bits from both values.
            B::GetCurrentLifePercentage => match self.arg_unit(args, 0) {
                Some(u) => {
                    let unit = &self.st().units[u as usize];
                    let max = unit.stat(super::stat::MAXHP) >> 8;
                    if max == 0 { 0 } else { (unit.stat(super::stat::HITPOINTS) >> 8).wrapping_mul(100) / max }
                }
                None => 0,
            },
            B::GetQuestDataAncients => i32::from(self.st().quests.as_deref().is_some_and(crate::quest::a5q5::fight_not_started)),
            // The Overseer checks for Shenk during his turn, before selecting a skill.
            B::Quest31OnOverseerDeath => {
                if let Some(boss) = self.arg_unit(args, 0).and_then(|u| self.st().combat.monskill.boss_no.get(&u).copied()) {
                    self.ctx.st.with_quests(|quests, _| crate::quest::a5q1::on_overseer_death(quests, i32::from(boss)));
                }
                0
            }
            B::GetKillerUnit => self.arg_unit(args, 0)
                .and_then(|u| self.st().units[u as usize].last_attacker)
                .filter(|u| !self.st().combat.summon.freed.contains(u))
                .map_or(0, |u| ai_id(u) as i32),
            // Look up the first matching superunique row.
            B::TableSuperUniquesHardcodedGetSuperUniqueIndex => {
                usize::try_from(arg(0)).ok().filter(|&hc| hc <= 0x41).and_then(|hc| self.st().ai.super_unique_hardcoded.get(hc)).copied().unwrap_or(-1)
            }
            // The preset ranges are MonStats, SuperUniques, then other presets.
            B::MonsterTablesMapSuperUniqueId => match arg(0) {
                0 => arg(1).wrapping_add(self.st().ai.super_uniques.len() as i32).wrapping_add(self.monstats_count()),
                2 => arg(1).wrapping_add(self.monstats_count()),
                _ => arg(1),
            },
            B::MonsterTransformMonsterClass => match self.arg_unit(args, 0) {
                Some(u) => self.transform(u, arg(1), arg(2)),
                None => 0,
            },
            // A dead barricade anywhere in the player's nearby rooms suppresses the prompt roll.
            B::Quest32CheckNearbyPrisoners => {
                let Some(room) = self.room(arg(0) as UnitId) else { return 0 };
                let rooms = self.adjacent_rooms(room);
                i32::from(self.st().units.iter().any(|u| {
                    u.kind == UNIT_MONSTER
                        && u.class_id == CLASS_PRISON_BARRICADE
                        && u.mode == ai::mode::DEAD
                        && u.room.is_some_and(|r| rooms.contains(&r))
                }))
            }
            B::Quest32CheckWussieBarricade
            | B::Quest32IncrementWussieKillCount
            | B::Quest32OnBarricadeDestroyed
            | B::Quest32OnWussieAllPrisonersFreed => self.rescue_quest(b, args),
            B::Quest33StoreAnyaPosition
            | B::Quest33IsFrozenAnyaAlive
            | B::Quest33OnNpcNotifyPlayers
            | B::Quest33SpawnPortalNearAnya
            | B::Quest33StartAnyaRescuePhase
            | B::Quest34NpcSpawnPortalInAct5
            | B::Quest34OnNihlathakAI => self.anya_quest(b, args),
            B::NETD2GSSERVERSend0x8ANpcWantsInteract => {
                use d2_gs::d2gs_messages::{ServerMessage, s2c};

                if let Some(player) = self.arg_unit(args, 0)
                    && let Some(client) = self.st().units[player as usize].client
                {
                    let prompt = s2c::NpcWantsInteract { unit_type: arg(2) as u8, unit_id: arg(3) as u32 };
                    self.ctx.st.combat.direct.push((client, ServerMessage::NpcWantsInteract(prompt).encode()));
                }
                0
            }
            // Check quest requests for NPC interaction.
            B::QuestNpcWantsInteract => match (self.arg_unit(args, 0), self.arg_unit(args, 1)) {
                (Some(player), Some(npc)) => i32::from(super::quest_hooks::npc_wants_interact(self.ctx.st, player, npc)),
                _ => 0,
            },
            B::GetPlayerTradeTickOrBusy => {
                i32::from(self.arg_unit(args, 0).is_some_and(|player| super::quest_hooks::player_trade_busy(self.st(), player)))
            }
            // Check for an open NPC interaction and whether it belongs to this player.
            B::HasAiSub => self.arg_unit(args, 0).map_or(0, |npc| i32::from(super::quest_hooks::npc_busy(self.st(), npc, None))),
            B::HasUnitInSubAi => match (self.arg_unit(args, 0), self.arg_unit(args, 1)) {
                (Some(npc), Some(player)) => i32::from(super::quest_hooks::npc_busy(self.st(), npc, Some(player))),
                _ => 0,
            },
            // Switching AI requires mode bit 2 and class flag 16 with class flag 6 clear.
            B::CanSwitchAI => i32::from(can_switch_ai_class(self.st(), arg(0))),
            // Terror initialization saves the path target until the first flee decision.
            B::AiSetSwitchAiTargetParams => {
                let Some(u) = self.arg_unit(args, 0) else { return 0 };
                i32::from(self.ctx.set_switch_ai_target(u, arg(1), arg(2) as u32))
            }
            B::AiGetSwitchAiParam1 => self.arg_unit(args, 0).and_then(|u| self.st().combat.summon.switch_ai.get(&u)).map_or(0, |p| p.0),
            B::AiGetSwitchAiParam2 => self.arg_unit(args, 0).and_then(|u| self.st().combat.summon.switch_ai.get(&u)).map_or(0, |p| p.1 as i32),
            B::AiClearSwitchAiTargetParams => {
                if let Some(u) = self.arg_unit(args, 0) {
                    self.ctx.st.combat.summon.switch_ai.remove(&u);
                }
                0
            }
            // Translate AI alignment (0 evil, 1 neutral, 2 good) to live alignment (0 hostile, 1
            // friendly, 2 neutral).
            B::SetAlignment => {
                if let Some(u) = self.arg_unit(args, 0) {
                    let live = match arg(1) {
                        1 => 2,
                        2 => 1,
                        a => a,
                    };
                    crate::monster::live::quest_hooks::set_alignment(self.ctx.st, u, live, true);
                }
                0
            }
            // When the search flag is zero, find free space in neighboring rooms with mask 0x1C09.
            // Move collision and room membership and queue an update.
            B::ServerUnitRelocateUnit => {
                let Some(u) = self.arg_unit(args, 0) else { return 0 };
                if self.st().units[u as usize].kind != UNIT_MONSTER {
                    return 0;
                }
                let room = self.collision_room(arg(1));
                let size = self.unit_size_x(arg(0) as UnitId);
                let st = &mut *self.ctx.st;
                let unit = &mut st.units[u as usize];
                let Some(path) = unit.path.dynamic.as_mut() else { return 0 };
                let mut pt = [arg(2), arg(3)];
                let room = room.or_else(|| st.map.find_better_nearby_room(path.room, pt[0], pt[1]));
                let Some(room) = room else { return 0 };
                let destination = if arg(4) == 0 {
                    crate::world::free_coords::with_neighbour_rooms(&st.map, Some(room), &mut pt, size, 0x1c09, false)
                } else {
                    st.map.find_better_nearby_room(Some(room), pt[0], pt[1])
                };
                let Some(destination) = destination else { return 0 };
                // Crossing rooms stops the route but keeps the target, speed and footprint.
                // Landing adds presence separately before restoring the ground mask.
                if !path.move_unit_to_position(&mut st.map, Some(destination), pt) {
                    return 0;
                }
                unit.pos = (pt[0], pt[1]);
                self.ctx.sync_monster_room(u);
                self.ctx.st.teleported.insert(u);
                // A warp needs a room update. Only a separate mode change, such as
                // stopping a walk after arrival, should also send an animation.
                self.ctx.um(u).link_for_update();
                1
            }
            B::InactiveUnitCheckDeadMonsterAtCoords => i32::from(self.dead_catapult_at(arg(0), arg(1), arg(2), arg(3))),
            // The general death check treats missing and noncombat units as dead. The
            // monster-specific check reads Death and Dead modes only.
            B::CheckForModeZeroDeath => match self.who(arg(0) as UnitId) {
                Who::Unit(_) => self.live(arg(0) as UnitId).map_or(1, |u| i32::from(super::combat::summon::check_for_mode_zero_death(self.st(), u))),
                Who::Nothing | Who::Object(_) => 1,
            },
            B::CheckIfMonsterIsDead => match self.who(arg(0) as UnitId) {
                Who::Unit(u) => i32::from(u.dead()),
                Who::Nothing | Who::Object(_) => 0,
            },
            B::ROOMLinkUnitToUpdateList => {
                if let Some(u) = self.arg_unit(args, 0) {
                    self.ctx.um(u).link_for_update();
                }
                0
            }
            // Spawn near a unit.
            B::SpawnMonsterAtUnit => match self.arg_unit(args, 0) {
                Some(at) => self.ctx.spawn_monster_at_unit(at, arg(1), arg(2) as u32, arg(3), arg(4) as u16).map_or(0, |u| ai_id(u) as i32),
                None => 0,
            },
            // Spawn at room coordinates with the requested radius and flags.
            B::SpawnMonsterAtRoomPos => match u32::try_from(arg(0)) {
                Ok(room) => self
                    .ctx
                    .spawn_monster_at_room_pos(self.unit, room, (arg(1), arg(2)), arg(3), arg(4) as u32, arg(5), arg(6) as u16)
                    .map_or(0, |u| ai_id(u) as i32),
                Err(_) => 0,
            },
            // Resolve freed Cain's quest phase when quest data is available.
            B::Quest04StoreCairnStonesPosition => match self.arg_unit(args, 0) {
                Some(u) => {
                    let at = self.st().units[u as usize].pos;
                    self.ctx.st.with_quests(|quests, _| i32::from(crate::quest::hooks::store_cain_position(quests, at))).unwrap_or(0)
                }
                None => 0,
            },
            B::Quest04SpawnCainCage => {
                let cell = self.st().quests.as_deref().and_then(crate::quest::hooks::cain_cage_cell);
                if let (Some(_), Some((x, y))) = (self.arg_unit(args, 0), cell) {
                    let room = self.room(arg(0) as UnitId).map_or(-1, |r| self.better_room(r as i32, x, y));
                    let room = u32::try_from(room).ok();
                    self.ctx.st.with_quests(|quests, st| crate::quest::hooks::spawn_cain_cage(quests, room, st));
                    self.ctx.st.ai.cain_cage_room = room;
                }
                1
            }
            B::Quest04InitializeTristramObjects => {
                self.ctx.st.begin_cain_rescue();
                0
            }
            B::Quest04SetTristramActiveFlag => {
                self.ctx.st.with_quests(|quests, _| hooks::set_tristram_active_flag(quests));
                0
            }
            B::SetFlagToOpenedStairs => {
                self.ctx.st.with_quests(|quests, _| crate::quest::a5q6::set_flag_to_opened_stairs(quests));
                0
            }
            B::ZeroPathPointsSize | B::AllocDrlgDelete | B::RemoveCollisionVector | B::RemoveUnitFromRoom | B::FreeServerUnit => {
                self.departure(b, args);
                0
            }
            B::Quest26NotifyIzualKilledToPlayers => {
                self.ctx.st.with_quests(|quests, _| crate::quest::a4q1::notify_izual_killed(quests));
                0
            }
            B::Quest26CheckIzualNearPlayer => i32::from(self.izual_can_leave(args)),
            B::Quest26PlayIzualCompleteSoundToAll => {
                self.ctx.play_quest_sounds(crate::quest::a4q1::play_complete_sound_to_all);
                0
            }
            B::Quest09AICallbackGreaterMummy => {
                if let Some(unit) = self.arg_unit(args, 0) {
                    self.radament_ai(unit);
                }
                0
            }
            B::QuestShouldBlockJerhyn => i32::from(self.st().quests.as_deref().is_none_or(hooks::should_block_jerhyn)),
            B::Quest12CheckJerhynGateOpen => i32::from(self.ctx.st.quests.as_deref_mut().is_some_and(a2q4::check_jerhyn_gate_open)),
            B::Quest12IsSanctuaryComplete => i32::from(self.st().quests.as_deref().is_none_or(a2q4::sanctuary_complete)),
            B::Quest12CheckJournalState => i32::from(self.st().quests.as_deref().is_some_and(a2q4::journal_state)),
            B::Quest13AICallbackSummoner => {
                self.ctx.st.with_quests(|quests, _| a2q5::summoner_ai(quests));
                0
            }
            B::Quest14IsNpcStationary => i32::from(self.arg_unit(args, 0).is_some_and(|npc| self.tyrael_stationary(npc))),
            B::Quest14PlayCompletionSoundAll => {
                self.ctx.play_quest_sounds(a2q6::play_completion_sound_all);
                0
            }
            B::Quest20ActivateSerpentObject => {
                self.ctx.st.with_quests(|quests, _| crate::quest::a3q3::activate_serpent_object(quests));
                0
            }
            B::Quest22IsGoldenBirdQuestActive => i32::from(self.st().quests.as_deref().is_some_and(crate::quest::a3q5::golden_bird_dropped)),
            B::Quest21ClearGoldenBirdQuestFlag => {
                self.ctx.st.with_quests(|quests, _| crate::quest::a3q5::clear_golden_bird_dropped(quests));
                0
            }
            B::Quest24StartDarkWandererPortalTimer => {
                self.start_wanderer_timer(args);
                0
            }
            // The skill calls (`combat::mon_skill`).
            b => {
                let units: Vec<Option<UnitId>> = args.iter().map(|&a| self.live(a as UnitId)).collect();
                self.ctx.mon_skill_call(b, args, &units).unwrap_or(0)
            }
        }
    }
    fn player_position_history(&self, unit: UnitId) -> (u8, [(i32, i32); 20]) {
        self.live(unit)
            .and_then(|u| self.st().ai.player_history.get(&u))
            .map(|history| (history.next, history.positions))
            .unwrap_or_default()
    }
    fn player_reveal_coords(&self, unit: UnitId) -> (i32, i32) {
        self.live(unit).and_then(|u| self.st().ai.player_reveals.get(&u).copied()).unwrap_or_default()
    }
    fn skills_count(&self) -> i32 {
        self.st().combat.rules.as_ref().map_or(0, |r| r.skills.len() as i32)
    }
    fn skill_row(&self, skill: i32) -> Option<(u8, i16)> {
        self.skill_txt_row(skill).map(|r| (r.flags_hi, r.srvdofunc as i16))
    }
    fn has_skill_list(&self, unit: UnitId) -> bool {
        self.live(unit).is_some_and(|u| self.st().combat.monskill.order.contains_key(&u))
    }
    fn skill_aura(&self, skill: i32) -> Option<(i16, i16, u8)> {
        self.skill_txt_row(skill).map(|r| (r.aurastate as i16, r.auratargetstate as i16, r.attackrank))
    }
    fn skill_calc(&self, skill: i32, index: usize) -> i32 {
        self.skill_txt_row(skill).filter(|r| r.native || index < 4).and_then(|r| r.calc.get(index).copied()).unwrap_or(0)
    }
    fn skill_param(&self, skill: i32, index: usize) -> i32 {
        self.skill_txt_row(skill).and_then(|r| r.param.get(index)).copied().unwrap_or(0)
    }
    fn skill_aura_range_calc(&self, skill: i32) -> i32 {
        self.skill_txt_row(skill).map_or(0, |r| r.aurarangecalc)
    }
    fn skill_srv_missile(&self, skill: i32, index: usize) -> i16 {
        self.skill_txt_row(skill).map_or(-1, |r| r.srvmissile.get(index).copied().unwrap_or(-1) as i16)
    }
    fn skill_txt(&self, skill: i32, field: SkillField) -> i32 {
        let Some(r) = self.skill_txt_row(skill) else { return 0 };
        match field {
            SkillField::Flags0 => (r.flags & 0xFF) as i32,
            SkillField::CharClass => r.charclass,
            SkillField::SrvMissile0 => r.srvmissile[0],
            SkillField::AuraStat0 => r.aurastat0,
            SkillField::Summon => r.summon,
            SkillField::PetType => r.pettype,
            SkillField::ReqLevel => r.reqlevel,
            SkillField::Delay => r.delay,
            SkillField::EType => r.etype,
            SkillField::AiType => r.aitype,
            SkillField::AiBonus => r.aibonus,
        }
    }
    fn missiles_count(&self) -> i32 {
        self.st().combat.rules.as_ref().map_or(0, |r| r.missiles.len() as i32)
    }
    fn missile_range(&self, missile: i32) -> Option<i32> {
        let rules = self.st().combat.rules.as_ref()?;
        rules.missile_base_range(usize::try_from(missile).ok()?)
    }
    fn states_count(&self) -> i32 {
        self.st().rules.states.flags.len() as i32
    }
    fn state_group(&self, state: i32) -> i16 {
        // State group used for mutual exclusion.
        self.st().combat.rules.as_ref().and_then(|r| usize::try_from(state).ok().and_then(|s| r.sorc.state_groups.get(s).copied())).unwrap_or(0)
    }
    fn unit_seed(&mut self, unit: UnitId) -> Option<&mut Seed> {
        let u = self.live(unit)?;
        Some(&mut self.ctx.st.units[u as usize].seed)
    }
    fn monster_ai(&mut self, unit: UnitId) -> Option<&mut AiGeneral> {
        let u = self.live(unit)?;
        self.ctx.st.units[u as usize].ai.as_mut().map(|m| &mut m.ai)
    }
    fn unit_class(&self, unit: UnitId) -> i32 {
        match self.who(unit) {
            Who::Unit(u) => u.class_id,
            Who::Object(o) => o.class,
            Who::Nothing => 0,
        }
    }
    fn unit_flags(&self, unit: UnitId) -> u32 {
        let Some(u) = self.live(unit) else { return 0 };
        let delta = self.st().ai.flag_delta.get(&u).copied().unwrap_or(0);
        self.derived_flags(&self.st().units[u as usize]) ^ delta
    }
    fn set_unit_flags(&mut self, unit: UnitId, flags: u32) {
        let Some(u) = self.live(unit) else { return };
        store_unit_flags(self.ctx.st, u, flags);
    }
    // Pet movement uses only the teleport bit. Relocation already marks the monster,
    // so the follow-up write must share the same pending warp for all recipients.
    fn unit_flags_ex(&self, unit: UnitId) -> u32 {
        let Some(u) = self.live(unit) else { return 0 };
        if self.ctx.u(u).kind == UNIT_MONSTER && self.st().teleported.contains(&u) { UNITFLAGEX_TELEPORTED } else { 0 }
    }
    fn set_unit_flags_ex(&mut self, unit: UnitId, flags: u32) {
        let Some(u) = self.live(unit) else { return };
        if self.ctx.u(u).kind != UNIT_MONSTER {
            return;
        }
        if flags & UNITFLAGEX_TELEPORTED != 0 {
            self.ctx.st.teleported.insert(u);
        } else {
            self.ctx.st.teleported.remove(&u);
        }
    }
    fn monster_stats(&self, class: i32) -> Option<MonStatsAi> {
        self.monster_row(class)
    }
    fn monster_drain(&self, unit: UnitId, difficulty: u8) -> Option<u8> {
        let Who::Unit(target) = self.who(unit) else { return None };
        let class = &self.st().rules_for(target).class;
        // A missing target row must not inherit the area's primary class drain.
        if target.kind != UNIT_MONSTER || class.id != target.class_id {
            return None;
        }
        class.drain.get(usize::from(difficulty)).copied()
    }
    fn spawn_parameters(&mut self, unit: UnitId, class_callback: Option<i32>) -> (i32, i32, i32, u32) {
        let Some(u) = self.live(unit) else { return (0, 0, 0, ai::mode::NEUTRAL) };
        let mut seed = self.st().units[u as usize].seed.clone();
        let result = self.spawn_parameters_for(unit, 0, 0, &mut seed, class_callback);
        self.ctx.st.units[u as usize].seed = seed;
        result
    }
    /// Choose generator class, position and mode. The Crab keeps a clone or rolls a tentacle from
    /// the supplied seed. Huts and Nihlathak use the callback. Other bases default to a neutral
    /// skeleton at the origin.
    fn spawn_parameters_for(&mut self, unit: UnitId, class: i32, rand: i32, seed: &mut Seed, class_callback: Option<i32>) -> (i32, i32, i32, u32) {
        const BASE_FOUL_CROW_NEST: i32 = 206;
        const BASE_MUMMY_GENERATOR: i32 = 228;
        const BASE_BLOOD_RAVEN: i32 = 267;
        const BASE_SAND_MAGGOT_QUEEN: i32 = 284;
        const BASE_FLESH_SPAWNER1: i32 = 298;
        const BASE_EVIL_HOLE: i32 = 321;
        const BASE_SUCKER_NEST: i32 = 334;
        const BASE_MINION_SPAWNER: i32 = 484;
        const BASE_NIHLATHAK_NPC: i32 = 526;
        const BASE_HUT: i32 = 528;
        const BASE_ANCIENT_STATUE1: i32 = 537;
        const BASE_CRAB: i32 = 544;
        const CLASS_SKELETON1: i32 = 0;
        const CLASS_HUNGRY_DEAD: i32 = 6;
        const CLASS_FOUL_CROW: i32 = 15;
        const CLASS_FALLEN: i32 = 19;
        const CLASS_SAND_MAGGOT: i32 = 68;
        const CLASS_SUCKER: i32 = 114;
        const CLASS_FLESH_BEAST1: i32 = 301;
        const CLASS_ANCIENT_BARBARIAN: i32 = 540;
        const CLASS_TENTACLE1: i32 = 562;
        const CLASS_CLONE: i32 = 570;
        const CLASS_DEMON_HOLE: i32 = 711;
        const CLASS_MEGA_DEMON6: i32 = 712;
        const STATE_INVIS: u32 = 146;
        let count = self.monstats_count();
        let valid = |c: i32| if (0..count).contains(&c) { c } else { -1 };
        let default = (valid(CLASS_SKELETON1), 0, 0, ai::mode::NEUTRAL);
        let Some(u) = self.live(unit) else { return default };
        let me = &self.st().units[u as usize];
        if me.kind != UNIT_MONSTER {
            return default;
        }
        let (own, (x, y)) = (me.class_id, me.pos);
        // Use the path target.
        let sp1 = me.path.dynamic.as_ref().map_or((0, 0), |p| (i32::from(p.target[0]), i32::from(p.target[1])));
        let base = self.monster_row(own).map_or(own, |r| i32::from(r.base_id));
        // Match the spawning unit's position in its class chain.
        let by_chain = |view: &Self, class: i32| crate::monster::ai_act4::monster_class_by_difficulty(view, valid(class), view.chain_index(own));
        // x + (0..24) - 12 and y likewise, x drawn first.
        let scatter = move |seed: &mut Seed| {
            let dx = seed.draw_below(24) as i32 - 12;
            let dy = seed.draw_below(24) as i32 - 12;
            (x.wrapping_add(dx), y.wrapping_add(dy))
        };
        match valid(base) {
            BASE_FOUL_CROW_NEST => (by_chain(self, CLASS_FOUL_CROW), x, y + 3, ai::mode::NEUTRAL),
            BASE_MUMMY_GENERATOR => {
                // Apply the level's spawn class substitution if present.
                let corpse = valid(CLASS_DRIED_CORPSE);
                let level = self.ctx.unit_populated_level_id(u);
                let spawned = self.st().ai.level_bases.get(&(level, corpse)).copied().unwrap_or(corpse);
                (spawned, x, y + 2, ai::mode::NEUTRAL)
            }
            BASE_BLOOD_RAVEN => (valid(CLASS_HUNGRY_DEAD), sp1.0, sp1.1, ai::mode::SKILL1),
            BASE_SAND_MAGGOT_QUEEN => (by_chain(self, CLASS_SAND_MAGGOT), x + 8, y, ai::mode::SKILL1),
            BASE_EVIL_HOLE => (valid(if own == CLASS_DEMON_HOLE { CLASS_MEGA_DEMON6 } else { CLASS_FALLEN }), x, y, ai::mode::NEUTRAL),
            BASE_FLESH_SPAWNER1 => (by_chain(self, CLASS_FLESH_BEAST1), sp1.0, sp1.1, ai::mode::NEUTRAL),
            BASE_SUCKER_NEST => (by_chain(self, CLASS_SUCKER), x - 2, y - 2, ai::mode::NEUTRAL),
            BASE_MINION_SPAWNER => (by_chain(self, CLASS_MINION_EXP), x, y + 3, ai::mode::NEUTRAL),
            BASE_NIHLATHAK_NPC | BASE_HUT => match class_callback {
                Some(spawned) => (spawned, x + 2, y + 2, ai::mode::NEUTRAL),
                None => {
                    // Without a callback the game stops with an internal error.
                    let frame = self.ctx.now();
                    self.ctx.log(Event::Unported { frame, unit: u, what: "MonsterGetSpawnParameters Hut / Nihlathak NPC base without a class callback" });
                    (valid(CLASS_SKELETON1), x + 2, y + 2, ai::mode::NEUTRAL)
                }
            },
            BASE_ANCIENT_STATUE1 => {
                let spawned = by_chain(self, CLASS_ANCIENT_BARBARIAN);
                self.ctx.set_state(u, STATE_INVIS, true);
                (spawned, x, y + 2, ai::mode::NEUTRAL)
            }
            BASE_CRAB if class == valid(CLASS_CLONE) => {
                let (sx, sy) = scatter(seed);
                (class, sx, sy, ai::mode::NEUTRAL)
            }
            BASE_CRAB => {
                let steps = (seed.draw_below(2) as i32).wrapping_add(rand);
                let spawned = crate::monster::ai_act4::monster_class_by_difficulty(&*self, valid(CLASS_TENTACLE1), steps);
                let (sx, sy) = scatter(seed);
                (spawned, sx, sy, ai::mode::ATTACK1)
            }
            _ => default,
        }
    }
    fn free_coordinates(&mut self, room: i32, x: i32, y: i32, size: i32, mask: i32, flag: i32) -> Option<(i32, i32, i32)> {
        let map = &self.st().map;
        if map.rooms.is_empty() {
            // Without level rooms, treat the area as a single open room.
            return (room >= 0).then_some((room, x, y));
        }
        let mut pt = [x, y];
        let start = self.collision_room(room)?;
        let found = crate::world::free_coords::with_neighbour_rooms(map, Some(start), &mut pt, size, mask as u16, flag != 0)?;
        Some((found as i32, pt[0], pt[1]))
    }
    fn free_coordinates_increment(&mut self, room: i32, x: i32, y: i32, size: i32, mask: i32, step: i32) -> Option<(i32, i32, i32)> {
        if step <= 0 {
            return None;
        }
        let map = &self.st().map;
        if map.rooms.is_empty() {
            return (room >= 0).then_some((room, x, y));
        }
        let mut pt = [x, y];
        let start = self.collision_room(room)?;
        let found = crate::world::free_coords::with_increment(map, Some(start), &mut pt, size, mask as u16, step)?;
        Some((found as i32, pt[0], pt[1]))
    }
    fn find_cull_range(&mut self, room: i32, x: i32, y: i32, radius: i32) -> Vec<UnitId> {
        let Ok(room) = u32::try_from(room) else { return Vec::new() };
        monster_candidates(self.st(), room, x, y, radius).into_iter().map(ai_id).collect()
    }
    fn set_ai_argument(&mut self, actor: &mut AiMonster, unit: UnitId, number: i32, value: i32) {
        self.call(B::SetAiArgument, &[unit as i32, number, value]);
        // The thinking monster's local copy replaces its stored AI after this decision.
        if unit == actor.id {
            actor.ai.set_argument(number, value);
        }
    }
    fn grant_wisp_magic_find(&mut self, player: UnitId, bonus: i32, expire: i32) {
        let Some(unit) = self.live(player) else { return };
        let target = self.ctx.u(unit);
        if target.kind != UNIT_PLAYER {
            return;
        }
        let mut list = super::StatList::new(2, expire, target.kind, target.guid);
        list.expire = super::Expire::NoCallback;
        list.set_stat(ai::UNITSTAT_ITEM_MAGICBONUS, bonus, 0);
        self.ctx.set_event_kind(unit, super::EVENT_REMOVE_STATE, expire as u32, 0, 0);
        self.ctx.um(unit).states.attach(list);
    }
    fn room_units(&self, room: u32) -> Vec<UnitId> {
        let st = self.st();
        // Players and monsters share the room list. Equal-distance targets keep
        // the first match, so a returning unit must precede older residents.
        let mut units: Vec<_> = st.units.iter().rev().filter(|u| u.room == Some(room)).collect();
        units.sort_by_key(|u| std::cmp::Reverse(u.room_link));
        let objects = st.ai.objects.iter().enumerate().rev().filter(|(_, o)| o.room == Some(room)).map(|(k, _)| OBJECT_BASE + k as UnitId);
        units.into_iter().map(|u| ai_id(u.id)).chain(objects).collect()
    }
    fn room_clients(&self, room: u32) -> Vec<UnitId> {
        // A client belongs to every revealed room, even while its player moves between them.
        // Room client lists follow client storage order, independent of unit insertion order.
        let mut viewers: Vec<_> = self.st().units.iter().filter_map(|u| {
            let index = u.client?;
            let visible = if let Some(game) = self.ctx.game.as_deref() {
                let client = game.clients.get(index)?;
                client.unit.is_some() && client.room.is_some_and(|own| own == room || client.adjacent_rooms.contains(&room))
            } else {
                u.room == Some(room)
            };
            visible.then_some((index, ai_id(u.id)))
        }).collect();
        viewers.sort_unstable_by_key(|&(index, _)| index);
        viewers.into_iter().map(|(_, unit)| unit).collect()
    }
    fn monstats_count(&self) -> i32 {
        if let Some(t) = self.st().ai.monstats.as_ref() {
            return t.len() as i32;
        }
        let from_combat = self.st().combat.rules.as_ref().map_or(0, |r| r.summon.monstats_count);
        if from_combat > 0 {
            return from_combat;
        }
        std::iter::once(&self.st().rules)
            .chain(self.st().classes.iter())
            .map(|r| r.class.id + 1)
            .max()
            .unwrap_or(0)
    }
    fn pets(&self, owner: UnitId) -> Vec<UnitId> {
        self.live(owner).map_or_else(Vec::new, |o| AiHost::pets(&*self.ctx, o).into_iter().map(ai_id).collect())
    }
    fn player_pet_type(&self, owner: UnitId, guid: u32) -> Option<i32> {
        self.live(owner).and_then(|o| AiHost::player_pet_type(&*self.ctx, o, guid))
    }
    fn hireling_row(&self, expansion: bool, kind: i32, level: i32) -> Option<ai::HirelingRow> {
        AiHost::hireling_row(&*self.ctx, expansion, kind, level)
    }
    fn pet_types_count(&self) -> i32 {
        AiHost::pet_types_count(&*self.ctx)
    }
    fn unit_guid(&self, unit: UnitId) -> u32 {
        match self.who(unit) {
            Who::Unit(u) => u.guid,
            Who::Object(o) => o.guid,
            Who::Nothing => 0,
        }
    }
    fn room_coordinates(&mut self, room: i32) -> [i32; 4] {
        u32::try_from(room).ok().and_then(|r| self.st().ai.rooms.get(&r)).map_or([0; 4], |r| r.rect)
    }
    fn upgrade_anim_flags(&mut self, unit: UnitId) -> (u32, u32) {
        // A generated area can have only the last member of the chain in its live roster.
        let class = self.unit_class(unit);
        let chain = self.st().combat.rules.as_ref().and_then(|r| r.monskill.chain.get(class as usize));
        // Spotters negate these offsets before stepping by the room dimensions.
        match chain.map_or_else(|| self.chain_index(class), |&index| i32::from(index)) {
            1 | 2 => (1, 0),
            3 => (u32::MAX, 0),
            _ => (0, 1),
        }
    }
    fn spawn_random_position(&mut self, room: i32, coords: i32, base_id: i32, flag: i32) -> Option<(i32, i32)> {
        #[cfg(test)]
        self.ctx.st.ai.calls.push((B::SpawnFindRandomPositionForMonster, vec![room, coords, base_id, flag]));
        self.find_random_position(room, coords, base_id, flag)
    }
    fn spawn_random_position_at(&mut self, room: i32, coords: i32, base_id: i32, flag: i32, _x: i32, _y: i32) -> Option<(i32, i32)> {
        // The in-out words are outputs only: the search starts from the room seed.
        self.spawn_random_position(room, coords, base_id, flag)
    }
    fn super_unique_class(&self, index: i32) -> Option<i32> {
        usize::try_from(index).ok().and_then(|i| self.st().ai.super_uniques.get(i)).copied()
    }
    fn monster_region_behavior(&self, level: i32) -> i32 {
        self.st().ai.region_behavior.get(&level).copied().unwrap_or(-1)
    }
    fn set_monster_region_behavior(&mut self, level: i32, kind: i32) {
        self.ctx.st.ai.region_behavior.insert(level, kind);
    }
    fn monster_region_classes(&self, level: i32) -> Vec<i32> {
        super::region_classes(self.st(), level)
    }
    fn set_ai_cmd_arg(&mut self, unit: UnitId, index: usize, value: i32) {
        let Some(u) = self.live(unit) else { return };
        if let Some((ring, cur)) = self.ctx.st.ai.cmds.get_mut(&u)
            && let Some(c) = ring.get_mut(*cur)
        {
            c[index] = value;
        }
    }
    fn find_ai_cmd(&self, unit: UnitId, id: i32) -> Option<[i32; 5]> {
        let u = self.live(unit)?;
        let i = self.st().ai.find_cmd_index(u, id)?;
        Some(self.st().ai.cmds[&u].0[i])
    }
    fn set_found_ai_cmd_arg(&mut self, unit: UnitId, id: i32, index: usize, value: i32) {
        let Some(u) = self.live(unit) else { return };
        if let Some(i) = self.st().ai.find_cmd_index(u, id) {
            self.ctx.st.ai.cmds.get_mut(&u).expect("ring").0[i][index] = value;
        }
    }
    fn ai_command_counter(&self) -> i32 {
        self.st().ai.counter
    }
    fn set_ai_command_counter(&mut self, value: i32) {
        self.ctx.st.ai.counter = value;
    }
    fn map_ai(&self, unit: UnitId) -> Option<Vec<(i32, i32, i32)>> {
        self.st().ai.map_ai.get(&self.live(unit)?).cloned()
    }
    fn dark_wanderer_spawn(&mut self, unit: UnitId) -> Option<(i32, i32)> {
        self.wanderer_destination(unit)
    }
    fn jerhyn_ai(&mut self, monster: &mut AiMonster) -> [i32; 2] {
        let (_, flags) = self.quest_out(B::QuestJerhynNpcAILogic, &[monster.id as i32]);
        // Walk on the acting AI copy so the transition's seed and mode survive think writeback.
        if flags == [0, 0] {
            let data = &self.st().quests.as_ref().unwrap().quest(crate::quest::int::ARCANE).sp.a2q4;
            let (x, y) = (data.blocker_x, data.blocker_y);
            crate::monster::ai_move::walk_to_coords(self, monster, x, y);
        }
        flags
    }
    fn quest_out(&mut self, b: B, args: &[i32]) -> (i32, [i32; 2]) {
        #[cfg(test)]
        self.ctx.st.ai.calls.push((b, args.to_vec()));
        if b == B::QuestJerhynNpcAILogic {
            return (0, self.jerhyn_movement(args));
        }
        if b == B::Quest20GetSerpentLocation {
            return self.serpent_location();
        }
        if b == B::Quest32FindBarricadePortal {
            return self.barricade_portal(args).map_or((0, [0, 0]), |id| (1, [id as i32, 0]));
        }
        if b == B::Quest33GetAnyaOrPortalCoords {
            return self.anya_coords(args);
        }
        if b == B::Quest04GetCainPosition
            && let Some(u) = self.arg_unit(args, 0)
            && let Some(quests) = self.st().quests.as_deref()
        {
            return match crate::quest::hooks::cain_position(quests, self.st().units[u as usize].pos) {
                Some((x, y)) => (1, [x, y]),
                None => (0, [0, 0]),
            };
        }
        self.quest_parameters(b, args)
    }
    fn node_table_index(&self, unit: UnitId) -> i32 {
        let Some(u) = self.live(unit) else { return NO_NODE_TABLE };
        let st = self.st();
        if st.units[u as usize].kind == UNIT_PLAYER {
            // The player node tables 0..7, one player each.
            return st.combat.summon.player_table(u).map_or(NO_NODE_TABLE, |i| i as i32);
        }
        if st.units[u as usize].dead() {
            return NO_NODE_TABLE;
        }
        st.ai.node.get(&u).copied().unwrap_or(NO_NODE_TABLE)
    }
    fn expansion(&self) -> bool {
        self.st().rules.expansion
    }
    fn think_started(&mut self, unit: UnitId, function: &'static str) {
        let frame = self.ctx.now();
        if let Some(unit) = self.live(unit) {
            self.ctx.log(Event::Think { frame, unit, function });
        }
    }
}

/// Players and living monsters are valid targets. A monster's attackability depends on its class.
fn derived_flags(st: &State, unit: &Unit) -> u32 {
    use super::combat::summon::uflag;
    let summon = &st.combat.summon;
    let kept = if summon.has_flag(unit.id, uflag::NOXP) { UNITFLAG_NOXP } else { 0 }
        | if summon.has_flag(unit.id, uflag::NOTC) { UNITFLAG_NOTC } else { 0 };
    kept | match unit.kind {
        UNIT_PLAYER => UNITFLAG_TARGETABLE | UNITFLAG_CANBEATTACKED | UNITFLAG_ISVALIDTARGET,
        UNIT_MONSTER if unit.dead() => UNITFLAG_TARGETABLE,
        UNIT_MONSTER => {
            let attackable = st.rules_for(unit).class.flag2(super::flag::IS_ATT);
            UNITFLAG_TARGETABLE | UNITFLAG_ISVALIDTARGET | if attackable { UNITFLAG_CANBEATTACKED } else { 0 }
        }
        _ => 0,
    }
}

/// Check attackability after applying AI edits to derived flags.
pub(super) fn can_be_attacked(st: &State, unit: UnitId) -> bool {
    let delta = st.ai.flag_delta.get(&unit).copied().unwrap_or(0);
    (derived_flags(st, &st.units[unit as usize]) ^ delta) & UNITFLAG_CANBEATTACKED != 0
}

/// Clear unit flags outside an AI decision.
pub(super) fn clear_unit_flags(st: &mut State, unit: UnitId, mask: u32) {
    let derived = derived_flags(st, &st.units[unit as usize]);
    let flags = (derived ^ st.ai.flag_delta.get(&unit).copied().unwrap_or(0)) & !mask;
    store_unit_flags(st, unit, flags);
}

/// Set unit flags outside an AI decision.
pub(super) fn set_unit_flag_bits(st: &mut State, unit: UnitId, mask: u32) {
    let derived = derived_flags(st, &st.units[unit as usize]);
    let flags = (derived ^ st.ai.flag_delta.get(&unit).copied().unwrap_or(0)) | mask;
    store_unit_flags(st, unit, flags);
}

/// Store experience and treasure suppression with summon flags. Keep the remaining changes as AI
/// overrides.
fn store_unit_flags(st: &mut State, unit: UnitId, flags: u32) {
    use super::combat::summon::uflag;
    st.combat.summon.set_flag(unit, uflag::NOXP, flags & UNITFLAG_NOXP != 0);
    st.combat.summon.set_flag(unit, uflag::NOTC, flags & UNITFLAG_NOTC != 0);
    let derived = derived_flags(st, &st.units[unit as usize]);
    st.ai.flag_delta.insert(unit, flags ^ derived);
}

/// Check class rules for AI switching.
pub(super) fn can_switch_ai_class(st: &State, class: i32) -> bool {
    std::iter::once(&st.rules)
        .chain(st.classes.iter())
        .find(|r| r.class.id == class)
        .is_some_and(|r| r.class.can_switch_ai())
}

/// Change a monster's AI between decisions, for example when applying terror or a curse.
pub(super) fn attach_special(ctx: &mut Ctx<'_>, unit: UnitId, function_id: i32) -> bool {
    let Some(mut monster) = ctx.st.units[unit as usize].ai.clone() else { return false };
    monster.mode = ctx.st.units[unit as usize].mode;
    monster.seed = ctx.st.units[unit as usize].seed.clone();
    monster.id = ai_id(unit);
    let ok = crate::monster::ai_special::attach_correct_ai_function(&mut AiView { ctx, unit }, &mut monster, function_id);
    monster.id = unit;
    let u = &mut ctx.st.units[unit as usize];
    u.seed = monster.seed.clone();
    u.ai = Some(monster);
    ok
}

/// `ai::execute_ai` for a live monster through the view.
pub(super) fn execute(ctx: &mut Ctx<'_>, unit: UnitId, monster: &mut AiMonster) -> ai::AiOutcome {
    monster.id = ai_id(unit);
    // Vultures and Frog Demons edit targeting on the acting copy, including
    // before a landing attempt that can fail without changing the path.
    const TARGET_FLAGS: u32 = UNITFLAG_TARGETABLE | UNITFLAG_CANBEATTACKED | UNITFLAG_ISVALIDTARGET;
    let flight = matches!(monster.stats.ai, 23 | 52);
    if flight {
        monster.flags = (monster.flags & !TARGET_FLAGS) | (unit_flags(ctx, unit) & TARGET_FLAGS);
    }
    let before = monster.flags;
    let outcome = ai::execute_ai(&mut AiView { ctx, unit }, monster);
    let changed = (before ^ monster.flags) & TARGET_FLAGS;
    if flight && changed != 0 {
        let flags = (unit_flags(ctx, unit) & !changed) | (monster.flags & changed);
        store_unit_flags(ctx.st, unit, flags);
    }
    monster.id = unit;
    outcome
}

/// Assign a live monster's AI function.
pub(super) fn attach_ai(ctx: &mut Ctx<'_>, unit: UnitId, function_id: i32) {
    if ctx.u(unit).ai.is_some() {
        let _ = attach_special(ctx, unit, function_id);
    }
}

/// Look up the containing room and record the caller in events.
pub(super) fn better_room(ctx: &mut Ctx<'_>, unit: UnitId, room: u32, x: i32, y: i32) -> Option<u32> {
    let view = AiView { ctx, unit };
    u32::try_from(view.better_room(room as i32, x, y)).ok()
}

/// Skill-driven generators draw from the unit's own seed.
pub(super) fn spawn_parameters(ctx: &mut Ctx<'_>, unit: UnitId, class: i32, rand: i32) -> (i32, i32, i32, u32) {
    let mut seed = ctx.st.units[unit as usize].seed.clone();
    let result = AiView { ctx, unit }.spawn_parameters_for(ai_id(unit), class, rand, &mut seed, None);
    ctx.st.units[unit as usize].seed = seed;
    result
}

/// Find a spawn position with `AiView::ring_place`.
pub(super) fn place_monster(ctx: &mut Ctx<'_>, unit: UnitId, room: u32, at: (i32, i32), class: i32, radius: i32, flags: u16) -> Option<(i32, i32)> {
    AiView { ctx, unit }.ring_place(room, at.0, at.1, class, radius, flags)
}

impl AiExt {
    /// Death removes attackability and target validity from the derived flags. Discard
    /// live overrides of those bits so an untargetable rider stays unattackable as a corpse.
    pub(super) fn clear_attack_overrides_on_death(&mut self, unit: UnitId) {
        if let Some(delta) = self.flag_delta.get_mut(&unit) {
            *delta &= !(UNITFLAG_CANBEATTACKED | UNITFLAG_ISVALIDTARGET);
        }
    }

    /// Prepend to table 8 or 9 unless the unit already belongs to a table.
    pub(crate) fn add_node(&mut self, unit: UnitId, table: i32) {
        if !matches!(table, 8 | 9) || self.node.contains_key(&unit) {
            return;
        }
        self.tables[(table - 8) as usize].insert(0, unit);
        self.node.insert(unit, table);
    }

    /// Check membership in either monster node table.
    pub(crate) fn has_node(&self, unit: UnitId) -> bool {
        self.node.contains_key(&unit)
    }

    /// Remove the unit from its node table.
    pub(crate) fn remove_node(&mut self, unit: UnitId) {
        if let Some(table) = self.node.remove(&unit)
            && let Some(list) = self.tables.get_mut((table - 8) as usize)
        {
            list.retain(|&u| u != unit);
        }
    }
}

/// Build sound packet 0x2C for the controlling unit. Omit sounds addressed to another unit.
pub(super) fn sound_packet(st: &State, unit: &Unit, control: Option<UnitId>) -> Option<Vec<u8>> {
    let &(sound, update) = st.ai.sounds.get(&unit.id)?;
    if update.is_some() && update != control {
        return None;
    }
    let mut packet = vec![0x2C, unit.kind as u8];
    packet.extend_from_slice(&unit.guid.to_le_bytes());
    packet.extend_from_slice(&sound.to_le_bytes());
    Some(packet)
}
