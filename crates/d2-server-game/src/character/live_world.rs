//! Live realm games run at 25 Hz. Each game shares its seeded act layouts, combat, loot and
//! outgoing packet queues across players.
//!
//! Seats keep stable client indices. Placed players append and departed players leave empty
//! slots. Client updates visit the most recent logon first, even if an earlier client took
//! longer to load its character.
//!
//! Loading restores items, quests and skills and primes vitals before placement. Joining an act
//! reveals the spawn room and places the player. Later frames advance movement, retry pending
//! interactions on arrival and update room visibility.

use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    io,
    sync::{Arc, Mutex, PoisonError},
};

use d2_items::item_codec::Item as SavedItem;
use d2_save::item_save::{ItemRecordTree, ItemSectionRecords};
use crate::{
    act_environment::ActEnvironment,
    data_source::{DataRoot, DataSource},
    egress::{
        flush::{self, GameType},
        frame::{self, Client, Game, ModeMessage, STATE_IN_GAME, STATE_JOINING},
        queue::PacketQueue,
        vitals,
        writers::EventMessage,
    },
    multi_peer::{AdmitError, DISCONNECT_TIMED_OUT, LiveDeparture, Peer, QueueLoad},
    save_transfer::{SaveTransfer, UPLOAD_TOTAL_LIMIT},
};
use d2_gs::{d2gs::Position, d2gs_messages::{ClientMessage, ServerMessage, s2c}, skill_casts::CastPacket};

use crate::live_handoff::LiveGame;
use crate::{
    unit_guids::UnitGuids,
    item::ground::{Loot, LootData},
    item::resistance_scroll,
    item::walk::{ClassMovement, WalkAction, WalkRequest},
    monster::tables::{ANIMDATA_MEMBER, AnimData},
    monster::live::{
        Area, PlayerSpec,
        combat::merc_load::{HirelingTables, LEVEL_MESSAGE, MercLoad, PETTYPE_HIREABLE, pet_params_packet},
        combat::summon::{revive_cost, revive_cost_packet},
        combat::item_bridge::{PlayerAnim, sync_arms, sync_loaded_equipment},
        combat::pmode,
        combat::tables::arms,
    },
    path::{DynamicPath, PathEnv, PathTarget, TargetRef, UnitKind},
    preset_resources::{
        act1_town::moor_border::{
            room_population::PopulationStart,
        },
        table_records,
    },
    quest::{
        QuestItem, Quests, Request,
        session::{JoiningPlayer, LeavingPlayer, created_player_join_game, player_join_game_with_waypoints, player_leave_game_with_lookup, player_record, take_requests},
    },
    seed::streams::{GameRng, HostClock, UnitType},
    world::{
        free_coords,
        generated::World,
        portal::{self, PortalOperate, WorldObject},
        transition::{self, PlayerUnit},
    },
};

/// Movement packet bytes for neutral, walk and run modes.
const MOVE_BYTE_NEUTRAL: u8 = 7;
const MOVE_BYTE_WALK: u8 = 1;
const MOVE_BYTE_RUN: u8 = 0x17;
const MOVE_BYTE_WALK_TO_UNIT: u8 = 0;
const MOVE_BYTE_RUN_TO_UNIT: u8 = 0x18;
/// Player width for pathfinding and placement.
const PLAYER_SIZE: i32 = 2;
const PLAYER_UNIT_TYPE: u8 = 0;
/// 0x5A event type of a departure: left the game.
const EVENT_LEFT: u8 = 3;
/// Movement defaults when class data is unavailable.
const BASE_MOVEMENT: ClassMovement = ClassMovement { walk_velocity: 6 << 8, run_bonus: 50, run_drain: 0 };
/// Town level IDs in act order.
const TOWN_LEVELS: [i32; 5] = [1, 40, 75, 103, 109];
/// CharStats row size and byte offset of ToHitFactor.
const CHARSTATS_ROW: usize = 0xC4;
const TO_HIT_FACTOR: usize = 0x3C;
/// Parameterless stats written back to the save.
const STAT_HITPOINTS: u32 = 6;
const STAT_MAXHP: u32 = 7;
const STAT_MANA: u32 = 8;
const STAT_MAXMANA: u32 = 9;
const STAT_MAXSTAMINA: u32 = 11;
const STAT_LEVEL: u32 = 12;
const STAT_EXPERIENCE: u32 = 13;
/// Unspent stat and skill points.
const STAT_STATPTS: u32 = 4;
const STAT_NEWSKILLS: u32 = 5;
/// Stashed and carried gold.
pub(super) const STAT_GOLDBANK: u32 = 15;
const STAT_GOLD: u32 = 14;
/// State applied after portal travel and its duration in frames.
const STATE_JUST_PORTALED: u32 = 102;
const JUST_PORTALED_FRAMES: u32 = 0x4b;
/// Maximum distance to the target of an item use (0x20).
const USE_ITEM_RANGE: i32 = 0x32;
/// Collision mask for finding a free relocation point in or near the destination room.
const RELOCATE_MASK: u16 = 0x1c09;

/// One loaded character as the live world places it.
pub struct LivePlayer {
    /// The egress client from the save (`character::egress_client::owner_client`), unplaced.
    pub client: Client,
    pub(crate) hands: Option<super::save_file::SavedHands>,
    pub(crate) strength: i32,
    pub(crate) dexterity: i32,
    pub(crate) vitality: i32,
    pub(crate) energy: i32,
    pub(crate) armor_class: i32,
    /// Saved unspent stat and skill points.
    pub(crate) stat_points: i32,
    pub(crate) new_skills: i32,
    /// Saved stash gold.
    pub(crate) gold_bank: i32,
    /// Other saved base stats past stash gold (`ItemStatCost` rows kept in the character save).
    pub(crate) saved_stats: Vec<(u32, i32)>,
    /// Hotkeys and class skill count used to resolve item GUIDs for 0x7B after inventory loading.
    pub(crate) hotkeys: Option<(super::hotkeys::HotkeyImage, usize)>,
    /// Two little-endian introduction bitsets for this difficulty. The first tracks NPCs already
    /// spoken to.
    pub(crate) spoken: u64,
    pub(crate) intro2: u64,
    /// A native character loads all item sections together.
    pub(crate) native_items: Option<super::native_items::NativeItems>,
    /// Decoded inventory records and their original bytes, or `None` if decoding failed.
    pub(crate) items: Option<(Vec<SavedItem>, Vec<u8>)>,
    pub(crate) gold: i32,
    pub(crate) expansion: bool,
    pub(crate) difficulty: u8,
    /// True for multiplayer games, including ladder games.
    pub(crate) ladder: bool,
    /// Quest progress for the current difficulty.
    pub(crate) quest_record: [u16; 48],
    /// Hireling record from the save header.
    pub(crate) hireling: Option<d2_save::save_header::SavedHireling>,
    /// In classic games the joining act determines whether the hireling can appear.
    pub(crate) act: u8,
    /// Learned skills as `(skill, base level)`.
    pub(crate) skills: Vec<(i32, i32)>,
    /// Saved Iron Golem item (0x666b), including socket contents.
    pub(crate) golem: Option<SavedItem>,
    /// Saved hireling items (0x666a), including socket contents.
    pub(crate) hireling_items: Vec<SavedItem>,
    /// Waypoints for this difficulty, with a 0x102 signature and seven bit words.
    pub(crate) waypoints: [u16; 8],
    /// True when a header-only save created a new character during loading.
    pub(crate) created: bool,
    /// Decoded corpse items with nested socket contents and the original bytes. An empty list gives
    /// `Some(None)`, a decode failure gives `None`. Placement ignores the saved position.
    pub(crate) corpse: Option<Option<(Vec<SavedItem>, Vec<u8>)>>,
}

#[cfg(feature = "test-support")]
impl LivePlayer {
    /// The restored record before the new game's quest callbacks run.
    pub fn loaded_quest_record(&self) -> &[u16; 48] {
        &self.quest_record
    }
}

/// Base stats past stash gold that the character save keeps (`Saved` with a `CSvBits` width),
/// below the 9-bit stat list terminator.
pub(crate) fn extra_saved_stats<'a>(
    base: &'a BTreeMap<u32, i32>,
    stat_save: &'a [crate::item::tables::StatSave],
) -> impl Iterator<Item = (u32, i32)> + 'a {
    base.range(STAT_GOLDBANK + 1..super::save_file::STAT_END)
        .filter(|&(&id, _)| stat_save.get(id as usize).is_some_and(|cost| cost.character_saved()))
        .map(|(&id, &value)| (id, value))
}

/// Present restored roots to the join callbacks in the same order used for live quest lookups.
fn restored_quest_items(tables: &crate::item::tables::ItemTables, inventory: &crate::item::pickup::Inventory, difficulty: u8) -> Vec<QuestItem> {
    crate::item::trade::quest_item_candidates(tables, inventory, difficulty)
        .map(|(_, item)| QuestItem {
            guid: item.guid,
            code: item.code,
            quest: tables.item(item.class_id).map_or(0, |row| row.quest_id()),
        })
        .collect()
}

fn join_wearer(client: &Client, player: &LivePlayer) -> crate::item::equip::Wearer {
    crate::item::equip::Wearer {
        class_id: i32::from(client.class),
        level: i32::from(client.level),
        strength: player.strength,
        dexterity: player.dexterity,
        weapon_req_percent: 0,
        expansion: player.expansion,
    }
}

/// Skill selection and the first stamina update precede placement. Read the equipment bonuses
/// here, leaving the base maximum intact for the area's later item sync.
fn restore_join_equipment(client: &mut Client, player: &LivePlayer, loot: &mut Loot, index: usize, restored: &[crate::item::save::RestoredRecord]) {
    use crate::item::{
        statlist::{Env, UnitRef, unit_type},
        stats::{charstats_env, player_graph},
    };
    use crate::monster::live::stat;

    let wearer = join_wearer(client, player);
    let Some(vitals) = client.unit.as_mut() else { return };
    let Some(inv) = loot.inventories.iter_mut().find(|inv| inv.client == index && !inv.items.is_empty()) else {
        // A nonempty saved list can lose every root during placement.
        if player.native_items.is_some() {
            let (life, mana) = (vitals.max_life, vitals.max_mana);
            super::native_load::restore_resources(vitals, life, mana);
        }
        return;
    };
    let owner = UnitRef { kind: unit_type::PLAYER, guid: client.guid, class_id: wearer.class_id };
    let mut base = BTreeMap::from([
        (stat::LEVEL, wearer.level),
        (stat::STRENGTH, wearer.strength),
        (stat::DEXTERITY, wearer.dexterity),
        (stat::VITALITY, player.vitality),
        (STAT_MAXSTAMINA, vitals.max_stamina),
    ]);
    if player.native_items.is_some() {
        base.insert(stat::ENERGY, player.energy);
        base.insert(STAT_MAXHP, vitals.max_life);
        base.insert(STAT_MAXMANA, vitals.max_mana);
    }
    let env = Env { charstats: charstats_env(&loot.data.charstats), time: None, ..Env::default() };
    let tables = &loot.data.tables;
    let (graph, root) = player_graph(tables, &inv.items, inv.primary_weapon, &wearer, owner, &base, env);
    inv.item_stats = graph.bonuses(&tables.stat_costs, root);
    if !restored.is_empty() {
        // Insert in reverse so each record keeps its position among scroll, book and trade messages.
        let grants = crate::item::skill_select::loaded_grant_updates(&loot.data.skill_rules, wearer.class_id, &player.skills, &graph, root, restored);
        for (item, skill, bonus) in grants.into_iter().rev() {
            let record = restored.iter().find(|r| r.guid == item).expect("attached item was restored");
            let update = ServerMessage::ItemOskill(s2c::ItemOskill {
                unit_id: client.guid, skill: skill as u16, bonus_level: bonus as u8, ..Default::default()
            });
            inv.direct.insert(record.direct_end, update.encode());
        }
    }
    vitals.stamina = graph.current_stat(&tables.stat_costs, owner, STAT_MAXSTAMINA);
    if player.native_items.is_some() {
        let life = graph.current_stat(&tables.stat_costs, owner, STAT_MAXHP);
        let mana = graph.current_stat(&tables.stat_costs, owner, STAT_MAXMANA);
        super::native_load::restore_resources(vitals, life, mana);
    }
}

/// The hireling's item list (empty without one) and the iron golem item of a save's item
/// sections, socket fillers nested.
pub(crate) fn saved_expansion_items(sections: &ItemSectionRecords) -> (Vec<SavedItem>, Option<SavedItem>) {
    let hireling = sections
        .mercenary
        .as_ref()
        .map_or_else(Vec::new, |list| list.roots.iter().map(ItemRecordTree::tree).collect());
    (hireling, sections.golem.as_ref().map(ItemRecordTree::tree))
}

/// Live state to write into one character's save.
#[derive(Clone, Debug, Default)]
pub struct LiveSave {
    /// Only used to compute equipment colors at the instant of the save.
    pub(super) active_states: crate::monster::states::StateMask,
    /// Keep a projection failure with the snapshot so the writer cannot save a partial inventory.
    pub(crate) native_items: Option<Result<super::native_items::Snapshot, String>>,
    /// Serialized items and carried gold once the inventory is live.
    pub(crate) carried: Option<(Vec<u8>, i32)>,
    pub(crate) hands: Option<super::save_file::SavedHands>,
    /// First active arm in the order used to number native skill owners.
    pub(super) native_first_arm: Option<u8>,
    /// Parameterless stats of the live unit.
    pub(crate) stats: Vec<(u32, i32)>,
    /// The unit's quest record of the game's difficulty `(difficulty, record)`.
    pub(crate) quests: Option<(u8, [u16; 48])>,
    /// Highest title progress earned this game. The save keeps any higher loaded title.
    pub(crate) progression: u8,
    /// NPC introduction bitsets for the current difficulty.
    pub(crate) intro: Option<super::save_file::NpcIntroBanks>,
    /// A snapshot replaces both loaded pets, even if neither remains.
    pub(super) pets: Option<super::save_file::SessionPets>,
    /// The unit's waypoint record of the game's difficulty `(difficulty, words)`
    /// (`0x102` signature plus seven bit words).
    pub(crate) waypoints: Option<(u8, [u16; 8])>,
    /// Hotkeys with live assignments and current carried item indices.
    pub(crate) hotkeys: Option<super::hotkeys::HotkeyImage>,
    /// Updated 30-byte class skill ranks after allocation or a respec.
    pub(crate) skills: Option<Vec<u8>>,
    /// Current act (0 through 4), stored as `act
    ///
    ///  0x80` for this difficulty.
    pub(crate) act: Option<u8>,
    /// Death sets bit 0x08 in the save header.
    pub(crate) died: bool,
    /// Map seed sent in 0x03 and written to the save header.
    pub(crate) init_seed: Option<u32>,
    /// Save the position and items of the most valuable corpse. `Some(None)` writes an empty list
    /// and `None` preserves the loaded block.
    pub(crate) corpse: Option<Option<(u32, u32, Vec<u8>)>>,
    /// Authoritative live bound demon state for Edition-3 Warlocks (`None` preserves baseline).
    pub(crate) bound_demon: Option<Option<crate::monster::live::combat::bound_demon::BoundDemonSave>>,
}

/// Player path, movement mode and pending interactions.
pub(super) struct Walker {
    path: DynamicPath,
    /// The player's active movement animation (Walk, TownWalk or Run).
    moving: Option<u32>,
    /// Insertion order of the current movement callback, independent of room changes.
    motion_link: u64,
    /// Object followed by this path. A later interaction can change the pending target.
    target: Option<u32>,
    /// Entity followed by a walk, run or interaction approach.
    entity_target: Option<(u8, u32)>,
    /// Warp to take on arrival (0x13, target type 5).
    warp_target: Option<u32>,
    /// Whether path calculation requested a unit update this frame.
    do_update: bool,
    /// Room insertion order, retained across moves within the same room.
    room_link: u64,
    strength: i32,
    dexterity: i32,
}

impl Walker {
    fn link_motion(&mut self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.motion_link = NEXT.fetch_add(1, Ordering::Relaxed);
    }

    /// Leaving a movement mode stops stepping without consuming or resetting the route.
    fn interrupt_motion(&mut self) {
        self.moving = None;
        self.target = None;
        self.entity_target = None;
        self.warp_target = None;
        self.do_update = false;
    }

    fn adopt_combat_path(&mut self, game: &mut Game, index: usize, path: DynamicPath) {
        self.interrupt_motion();
        self.path = path;
        if let Some(vitals) = game.clients[index].unit.as_mut() {
            vitals.path_sp1 = Some((u32::from(self.path.target[0]), u32::from(self.path.target[1])));
        }
    }

    fn refresh_velocity(&mut self, area: &Area, index: usize) {
        let Some(mode) = self.moving else { return };
        if let Some(player) = area.st.units.iter().find(|u| u.client == Some(index))
            && player.mode == mode
            && let Some(velocity) = human_movement_velocity(area, player, mode)
        {
            self.path.set_velocities(velocity);
        }
    }

    /// Keep the path and the area in the same mode so the next step can detect interruptions.
    fn set_motion(&mut self, area: &mut Area, game: &mut Game, index: usize, mode: u32, velocity: i32) {
        self.path.set_velocities(velocity);
        self.moving = Some(mode);
        self.do_update = true;
        if let Some(current) = area.player_mode_mut(index) {
            *current = mode;
        }
        if let Some(unit) = game.clients[index].unit.as_mut() {
            unit.mode = match mode {
                pmode::WALK => vitals::PlayerMode::Walk,
                pmode::TOWN_WALK => vitals::PlayerMode::TownWalk,
                _ => vitals::PlayerMode::Other,
            };
        }
    }

    /// Only the dynamic path tracks the current target. Pending interactions can
    /// outlive it or be replaced without changing the route.
    fn move_target(&self, guid: u32, world: &World<'_>, area: &Area, game: &Game) -> Option<(TargetRef, u32)> {
        let target = self.path.target_unit?;
        if target.kind == UnitKind::Player && target.id == guid {
            return None;
        }
        let room = live_world_cmds::entity_target_room(world, area, game, target.kind as u8, target.id)?;
        Some((target, room))
    }

    fn stop_to_others(&self, client: &Client) -> Vec<u8> {
        let [x, y] = self.path.subtile();
        ServerMessage::Cast(CastPacket::PlayerHit {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id: client.guid,
            hit_class: MOVE_BYTE_NEUTRAL,
            x,
            y,
            hit_type: 0,
            life: life_percent(client),
        })
        .encode()
    }

    /// Pair an entity move with its positional fallback. A missing target leaves
    /// only SP1, even if the player is still following the original path.
    fn mode_to_others(&self, index: usize, world: &World<'_>, area: &Area, game: &Game) -> (Vec<u8>, Option<(u32, Vec<u8>)>) {
        let client = &game.clients[index];
        let Some(mode) = self.moving else {
            return (self.stop_to_others(client), None);
        };
        let guid = client.guid;
        let [x, y] = self.path.subtile();
        let run = mode == pmode::RUN;
        let [target_x, target_y] = self.path.target;
        let point = ServerMessage::PlayerMove(s2c::PlayerMove {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id: guid,
            flags: if run { MOVE_BYTE_RUN } else { MOVE_BYTE_WALK },
            target_x,
            target_y,
            hit_class: 0,
            x,
            y,
        })
        .encode();
        let Some((target, room)) = self.move_target(guid, world, area, game) else {
            return (point, None);
        };
        let entity = ServerMessage::Cast(CastPacket::ToTarget {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id: guid,
            flags: if run { MOVE_BYTE_RUN_TO_UNIT } else { MOVE_BYTE_WALK_TO_UNIT },
            target_type: target.kind as u8,
            target_id: target.id,
            x,
            y,
        })
        .encode();
        (entity, Some((room, point)))
    }

    fn stage_mode(&mut self, index: usize, world: &World<'_>, area: &Area, game: &mut Game) {
        self.do_update = false;
        let (others, fallback) = self.mode_to_others(index, world, area, game);
        game.clients[index].mode_near_target = fallback;
        game.clients[index].mode_message = Some(ModeMessage { owner: None, others: Some(others) });
        frame::link_unit(game, index);
    }
}

/// A seat's slot in the world; a departed seat leaves `None` behind.
struct Slot {
    peer: Peer,
    /// Dropped with the connection after its terminal save has captured the proceeds.
    pending_sale: Option<live_world_npc::SalePayment>,
    /// A disconnect can consume the terminal save before the world removes the player.
    terminal_save_taken: bool,
    walker: Walker,
    /// The area's item list matched the save byte for byte at the load.
    items_live: bool,
    /// Edition comes from admission and must survive an empty or missing inventory.
    native_items: bool,
    stash_source: Option<Box<shared_stash::Source>>,
    /// The save's corpse list is the player's live one: the block decoded and its body, if any,
    /// was loaded with every item.
    corpse_live: bool,
    /// Live 16-slot hotkey table.
    pub(super) hotkeys: live_world_cmds::LiveHotkeys,
    /// A pending cutscene keeps the player busy until 0x48 arrives.
    pub(super) cutscene_pending: bool,
    /// Skill allocation or a respec changed the base ranks.
    pub(super) skills_dirty: bool,
    progression: u8,
    /// Death has set the save header's dead flag.
    pub(super) died: bool,
    /// Frame of the last accepted movement coordinate.
    coordinate_movement: super::coordinate_movement::CoordinateMovement,
}

/// Frame state shared by all loaded acts.
struct FrameState<'w> {
    npc: &'w mut live_world_npc::NpcHost,
    npc_seed: &'w mut crate::seed::Seed,
    acts: &'w mut [Option<live_world_act::ActSlot>; 5],
    client_acts: &'w [u8],
    slots: &'w mut Vec<Option<Slot>>,
    waypoints: &'w mut Vec<[u16; 8]>,
    portal_flags: &'w mut Vec<u32>,
    /// Direct commands hand gate travel back to the host before a save can observe the player.
    gate_travel: Option<&'w mut Vec<Request>>,
    error: Option<io::Error>,
}

impl FrameState<'_> {
    fn client_act(&self, index: usize) -> u8 {
        self.client_acts.get(index).copied().unwrap_or(0)
    }

    fn act_slot(&self, act: u8) -> &live_world_act::ActSlot {
        self.acts[usize::from(act)].as_ref().expect("act slot loaded")
    }

    fn act_slot_mut(&mut self, act: u8) -> &mut live_world_act::ActSlot {
        self.acts[usize::from(act)].as_mut().expect("act slot loaded")
    }

    /// Run an item or skill use with the portal restrictions and a callback. A cast at the player's
    /// position replaces the previous portal pair, links the new portals and plays the cast sound.
    fn with_town_portal_cast(
        &mut self,
        area: &mut Area,
        game: &mut Game,
        index: usize,
        itemless: bool,
        run: impl FnOnce(&mut Area, &mut Game, bool, &mut dyn FnMut(&mut crate::path::CollisionMap) -> bool),
    ) -> io::Result<()> {
        let act = self.client_act(index);
        let Some(slot) = self.slots[index].as_ref() else { return Ok(()) };
        let Some(room) = slot.walker.path.room else { return Ok(()) };
        let position = slot.walker.path.subtile().map(i32::from);
        let player_guid = game.clients[index].guid;
        let (base, count, local_room, blocked) = {
            let act_slot = self.act_slot(act);
            let Some(local) = act_slot.world.local_room(room) else { return Ok(()) };
            let level = act_slot.world.rooms[local].level;
            let prevent = area.st.combat.rules.as_ref().and_then(|r| r.prevent_town_portal.get(level as usize));
            let blocked = TOWN_LEVELS.contains(&level) || prevent.copied().unwrap_or(level == crate::preset_resources::act45::UBER_TRISTRAM);
            (act_slot.room_base, act_slot.world.rooms.len(), local, blocked)
        };
        let acts = &mut *self.acts;
        acts[usize::from(act)].as_mut().expect("act loaded").world.pull_room_seeds(area);
        let mut cast = None;
        let mut removed = Vec::new();
        let mut retire_other_acts = |acts: &mut [Option<live_world_act::ActSlot>], map: &mut crate::path::CollisionMap| {
            for other in acts.iter_mut().flatten() {
                if other.act != act {
                    let obase = other.room_base;
                    let ocount = other.world.rooms.len();
                    let oact = other.act;
                    removed.extend(map.with_act_slice(obase, ocount, oact, |omap| other.world.destroy_portal_pair(omap, index)));
                }
            }
        };
        let mut spawn = |map: &mut crate::path::CollisionMap| {
            if !itemless {
                retire_other_acts(acts, map);
            }
            let world = &mut acts[usize::from(act)].as_mut().expect("act loaded").world;
            let result = map.with_act_slice(base, count, act, |local_map| {
                if itemless {
                    world.town_portal_skill(local_map, index, player_guid, local_room, position)
                } else {
                    world.town_portal_scroll(local_map, index, player_guid, local_room, position)
                }
            });
            let spawned = result.as_ref().is_ok_and(|cast| cast.portals.is_some());
            if itemless && spawned {
                retire_other_acts(acts, map);
            }
            cast = Some(result);
            spawned
        };
        run(area, game, blocked, &mut spawn);
        portal::portals_removed(area, &removed);
        let world = &mut acts[usize::from(act)].as_mut().expect("act loaded").world;
        world.push_rooms(area);
        let Some(mut cast) = cast.transpose()? else { return Ok(()) };
        world.town_portal_quests(area, game, &cast)?;
        if cast.in_town {
            return Ok(());
        }
        for spawn in &mut cast.spawns {
            spawn.room += base as u32;
        }
        let player_count = self.slots.iter().flatten().count();
        let act_slot = self.acts[usize::from(act)].as_mut().expect("act slot loaded");
        hand_spawns_for_act(act_slot, area, game, &cast.spawns, player_count, &mut self.error);
        // Emit the field portal, newly populated objects from linking, then the town portal.
        if let Some((field, town)) = cast.portals {
            crate::world::host::link_population(&mut act_slot.world, area, game, &[field], &[town]);
        } else {
            act_slot.world.linked_objects.clear();
            act_slot.world.linked_warps.clear();
            act_slot.world.population_monsters.clear();
            act_slot.world.population_items.clear();
            act_slot.world.quiet_objects.clear();
        }
        // Attach the cast sound to the player.
        if !itemless || cast.portals.is_some() {
            area.attach_player_event_sound(game, index, portal::SOUND_CAST, false);
        }
        Ok(())
    }

    /// Resolve player interactions in action order. Replacing a portal can remove the
    /// target of a later Telekinesis cast on the same frame.
    fn drain_world_skill_uses(&mut self, area: &mut Area, game: &mut Game) -> io::Result<()> {
        use crate::monster::live::combat::skill_base::WorldSkillUse;
        for (client, request) in std::mem::take(&mut area.st.combat.world_skill_uses) {
            if self.slots.get(client).is_none_or(Option::is_none) {
                continue;
            }
            let request = if let WorldSkillUse::Telekinesis(cast) = request {
                let present = cast.kind == portal::UNIT_OBJECT && self.act_slot(self.client_act(client)).world.object(cast.guid).is_some();
                let Some(operation) = area.with_game_ctx(Some(game), |ctx| ctx.release_telekinesis(cast, present)) else { continue };
                operation
            } else {
                request
            };
            if let WorldSkillUse::OperateObject(guid) = request {
                let act = self.client_act(client);
                if self.act_slot(act).world.object(guid).is_some() {
                    operate_world_object(self, area, game, client, guid)?;
                    // The walker pass already ran. Announce an exit path started
                    // by this operation now, before the next frame takes a step.
                    if let Some(slot) = self.slots[client].as_mut()
                        && slot.walker.do_update && slot.walker.moving.is_some()
                    {
                        let world = &self.acts[usize::from(act)].as_ref().expect("act slot loaded").world;
                        slot.walker.stage_mode(client, world, area, game);
                    }
                }
                continue;
            }
            if let WorldSkillUse::Pickup(guid) = request {
                // Both kinds of removal prepend to the same room list. Move earlier
                // object deletions into it before this pickup adds its item deletion.
                let act = self.client_act(client);
                if let Some(loot) = area.st.loot.as_mut() {
                    queue_object_deletes(&mut self.act_slot_mut(act).world, loot);
                }
                area.telekinesis_pick(game, client, guid);
                continue;
            }
            let itemless = request == WorldSkillUse::TownPortal;
            self.with_town_portal_cast(area, game, client, itemless, |area, game, blocked, spawn| match request {
                WorldSkillUse::Telekinesis(_) | WorldSkillUse::OperateObject(_) | WorldSkillUse::Pickup(_) => {
                    unreachable!("Telekinesis handled before portal setup")
                }
                WorldSkillUse::TownPortal => {
                    if !blocked {
                        spawn(area.map_mut());
                    }
                }
                WorldSkillUse::Belt(item) => {
                    area.use_belt_at(game, client, item, false, blocked, Some(spawn));
                }
                WorldSkillUse::Stored(item) => {
                    // The skill selects a scroll or book. Token use belongs to direct inventory commands.
                    area.use_stored_item(game, client, item, blocked, Some(spawn));
                }
            })?;
        }
        Ok(())
    }

    fn room_level(&self, global: usize) -> Option<i32> {
        self.acts.iter().find_map(|slot| {
            let slot = slot.as_ref()?;
            let local = slot.world.local_room(global)?;
            Some(slot.world.rooms[local].level)
        })
    }
}

fn players(slots: &[Option<Slot>], game: &Game, area: &Area, world: &World<'_>) -> Vec<PlayerUnit> {
    slots
        .iter()
        .enumerate()
        .map(|(index, slot)| match slot {
            None => PlayerUnit::default(),
            Some(slot) => {
                let walker = &slot.walker;
                let unit = area.st.units.iter().find(|unit| unit.kind == u32::from(PLAYER_UNIT_TYPE) && unit.client == Some(index));
                // Use the loaded base attributes until the area owns the player unit.
                let player = match unit {
                    Some(unit) => transition::live_player(&area.st, game, index, unit),
                    None => {
                        let loot = area.st.loot.as_ref();
                        let base = transition::loaded_base(game.clients[index].level, walker.strength, walker.dexterity);
                        PlayerUnit {
                            attributes: transition::init_attributes(&base, loot.map_or(&[][..], |loot| &loot.data.tables.stat_costs[..])),
                            items: loot.map(|loot| loot.all_items_for_observer(index, game.clients[index].guid)).unwrap_or_default(),
                            ..Default::default()
                        }
                    }
                };
                // World paths can reach the destination before the area synchronizes positions.
                let world_mode = match unit.map(|u| u.mode) {
                    None => true,
                    Some(pmode::NEUTRAL | pmode::TOWN_NEUTRAL) => walker.moving.is_none(),
                    Some(pmode::WALK | pmode::TOWN_WALK | pmode::RUN) => walker.moving.is_some(),
                    _ => false,
                };
                let (mode_to_others, mode_near_target) = if world_mode {
                    let (packet, fallback) = walker.mode_to_others(index, world, area, game);
                    (Some(packet), fallback)
                } else {
                    (None, None)
                };
                PlayerUnit {
                    room: walker.path.room,
                    position: walker.path.subtile(),
                    mode_to_others,
                    mode_near_target,
                    room_link: walker.room_link,
                    ..player
                }
            }
        })
        .collect()
}

fn life_percent(client: &Client) -> u8 {
    client
        .unit
        .map_or(0, |unit| (i64::from(unit.hitpoints >> 8) * 100 / i64::from((unit.max_life >> 8).max(1))) as u8)
}

/// Send the joiner a position reassignment with fade (0x15), then 0x7E. The client ignores the
/// latter's padding. Reusing bytes 7..=10 of the reassignment is an approximation.
pub(super) fn join_placement_packets(guid: u32, x: u16, y: u16) -> [Vec<u8>; 2] {
    let reassign = ServerMessage::Reassign(s2c::Reassign { unit_type: PLAYER_UNIT_TYPE, unit_id: guid, x, y, reassign: 1 }).encode();
    let residue = reassign[7..11].to_vec();
    let cofs = ServerMessage::LoadMonsterCofs(s2c::LoadMonsterCofs { pad_01: residue }).encode();
    [reassign, cofs]
}

/// Initialize new rooms in all loaded acts before the first missile steps.
fn prepare(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game) -> io::Result<()> {
    // Sample only the current act. Closing or cancelling an interaction between frames
    // must take effect before any monster can think, including at the end of a walk.
    for (index, slot) in state.slots.iter().enumerate() {
        if let Some(slot) = slot {
            let world = &state.act_slot(state.client_act(index)).world;
            area.set_object_interaction(index, world.interact_info(index).is_some());
            // A missile can interrupt a new order before the first walking step.
            if let Some(unit) = area.st.units.iter_mut().find(|u| u.client == Some(index)) {
                unit.remember_host_path(&area.st.combat, &slot.walker.path);
            }
        }
    }
    area.relocate_monsters(game);
    // When a client reaches state 4, each player's pet list follows its 0x5B announcement.
    if game.clients.iter().any(|client| client.connection_state == STATE_JOINING) {
        for client in &mut game.clients {
            client.pet_list = area.pet_list_packets(client.guid);
        }
    }
    let player_count = state.slots.iter().flatten().count();
    let act_one_period = state.acts[0].as_ref().map_or(0, |slot| slot.env.period);
    for slot in state.acts.iter_mut().flatten() {
        slot.world.frame = game.frame;
        slot.world.act_one_period = act_one_period;
        // The AI's room seeds go back to the world before its draws, and the rooms the pass
        // allocated reach the AI's room table at once.
        slot.world.pull_room_seeds(area);
        let has_pending = (0..slot.world.rooms.len())
            .any(|room| slot.world.activation.is_allocated(room) && !slot.world.populated[room])
            || slot.world.population.is_dirty();
        if has_pending {
            // The object init functions of the pass read and write the game's quest data.
            if let Some(quests) = area.quests() {
                live_quest_view::pull(&mut slot.world.population.quest_view, quests);
            }
            let base = slot.room_base;
            let count = slot.world.rooms.len();
            let act = slot.act;
            let init = crate::stall_profile::span("init new rooms");
            let loot = area.st.loot.as_mut();
            let mut spawns = area.st.map.with_act_slice(base, count, act, |map| slot.world.init_new_rooms_with_items(map, loot))?;
            drop(init);
            if let Some(quests) = area.quests_mut() {
                live_quest_view::push(&mut slot.world.population.quest_view, quests);
            }
            crate::world::act45_live::flush_population_quest_packets(area, game);
            for spawn in &mut spawns {
                spawn.room += base as u32;
            }
            let _hand = crate::stall_profile::span("push rooms and spawns");
            slot.world.push_rooms(area);
            hand_spawns_for_act(slot, area, game, &spawns, player_count, &mut state.error);
            if slot.act == 0 {
                live_world_points::sync_cain_start(slot, area);
            }
            for room in std::mem::take(&mut slot.world.restored_item_rooms) {
                area.restore_room_items((base + room) as u32, game);
            }
            live_quest_view::finish_countess_chests(&mut slot.world, area, game);
        }
        let _link = crate::stall_profile::span("link objects");
        crate::world::host::link_population(&mut slot.world, area, game, &[], &[]);
        if let Some(mut quests) = area.st.quests.take() {
            crate::world::act45_live::sync_live_quest_units(&slot.world, area, &mut quests);
            crate::world::act45_live::load_preset_map_ai(&mut slot.world, &mut quests);
            sync_monster_regions(&slot.world, &mut quests);
            area.st.quests = Some(quests);
        }
    }
    Ok(())
}

/// The quest callbacks read a level's monster region: its spawn count and room counts come
/// from the population, its kill count from the quests' own death and resurrection counting.
fn sync_monster_regions(world: &crate::world::generated::World<'_>, quests: &mut crate::quest::Quests) {
    for wild in &world.population.wild {
        let region = quests.regions.entry(wild.id).or_default();
        region.spawn = (wild.region.spawn_count as u32).wrapping_add(region.spawn_shift as u32);
        region.rooms_count = wild.region.rooms_count;
        region.level_rooms = wild.region.level_rooms();
    }
}

/// The new monsters of a population pass for `slot` join the live area (the restored ones with
/// their saved state). `spawns` carry global room ids.
fn hand_spawns_for_act(
    slot: &mut live_world_act::ActSlot,
    area: &mut Area,
    game: &mut Game,
    spawns: &[crate::monster::live::SpawnSpec],
    player_count: usize,
    error_slot: &mut Option<io::Error>,
) {
    hand_room_spawns(&mut slot.world, area, game, spawns, player_count, error_slot);
}

fn hand_room_spawns(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    spawns: &[crate::monster::live::SpawnSpec],
    player_count: usize,
    error_slot: &mut Option<io::Error>,
) {
    let restored = std::mem::take(&mut world.restored);
    for spawn in spawns {
        if let Some(class) = spawn.class {
            match world.rules_for_new_class(class) {
                Ok(Some(rules)) => area.add_class_if_missing(rules),
                Ok(None) => {}
                Err(error) => {
                    error_slot.get_or_insert(error);
                }
            }
        }
    }
    area.add_spawns_with_restores(game, spawns, player_count, &restored);
    area.apply_monster_traits(&std::mem::take(&mut world.spawn_traits));
    area.attach_level_quests(spawns, |room| {
        world.local_room(room as usize).and_then(|local| world.rooms.get(local)).map(|entry| entry.level)
    });
    let base = world.room_base;
    let clients = &world.clients;
    let occupied = |global_room: u32| {
        (global_room as usize)
            .checked_sub(base)
            .and_then(|local| clients.get(local))
            .is_some_and(|&count| count > 0)
    };
    for record in &restored {
        area.restore_monster(record, &occupied);
    }
}

/// Place the pack in the impact room before player movement and room updates.
fn place_missile_packs(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game) -> io::Result<()> {
    let packs = std::mem::take(&mut area.st.combat.extra.super_uniques);
    if packs.is_empty() {
        return Ok(());
    }
    let player_count = state.slots.iter().flatten().count();
    for pack in packs {
        let Some((slot, room)) = state.acts.iter_mut().flatten().find_map(|slot| {
            let room = slot.world.local_room(pack.room)?;
            Some((slot, room))
        }) else { continue };
        slot.world.pull_room_seeds(area);
        let mut spawns = area.map_mut().with_act_slice(slot.room_base, slot.world.rooms.len(), slot.act, |map| {
            slot.world.spawn_missile_super_unique(map, room, pack.at, pack.row)
        })?;
        slot.world.push_rooms(area);
        for spawn in &mut spawns {
            spawn.room += slot.room_base as u32;
        }
        hand_spawns_for_act(slot, area, game, &spawns, player_count, &mut state.error);
    }
    Ok(())
}

/// Build an object path target from its fixed position, width and global room ID. Portals have no
/// door orientation.
pub(super) fn object_target(world: &World<'_>, object: &WorldObject) -> PathTarget {
    PathTarget {
        kind: UnitKind::Object,
        pos: object.position.map(|v| v as u16),
        size_x: object.shape.size[0],
        door_orientation_1: None,
        room: Some(world.global_room(object.room)),
        // The path type decides whether to lift this footprint while planning.
        removable: object.path_footprint(),
    }
}

/// A skill marker can land after walking has finished for this frame. Collision
/// already moved with the area unit. Stop the existing path without losing its speed or SP1.
fn finish_skill_teleports(state: &mut FrameState<'_>, area: &Area, game: &mut Game) {
    for &id in &area.st.teleported {
        let unit = &area.st.units[id as usize];
        let Some(index) = unit.client else { continue };
        let act = state.client_act(index);
        let Some(slot) = state.slots[index].as_mut() else { continue };
        let walker = &mut slot.walker;
        let old = walker.path.room;
        walker.interrupt_motion();
        walker.path.target = kept_sp1(game, index, &walker.path);
        if !walker.path.finish_relocation(area.map(), unit.room.map(|r| r as usize), [unit.pos.0, unit.pos.1]) {
            continue;
        }
        if old != walker.path.room {
            // The cast linked the player at the action marker, before this pass.
            walker.room_link = unit.room_link;
            if area.st.combat.sorc.notified_teleports.contains(&id) {
                // The cast already reconciled observers at its action marker.
                walker.path.flags &= !crate::path::FLAG_ROOM_CHANGED;
                continue;
            }
            let players = players(state.slots, game, area, &state.act_slot(act).world);
            let path = &mut state.slots[index].as_mut().expect("active slot").walker.path;
            transition::update_player_path_visibility(game, Some(area), &players, index, path);
        }
    }
}

/// Mirror Charge, leaps and knockback without stepping twice or re-centering on a cell.
fn sync_combat_path(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize) {
    let Some(slot) = state.slots.get_mut(index).and_then(Option::as_mut) else { return };
    let Some(player) = area.st.units.iter().find(|u| u.client == Some(index)).map(|u| u.id) else { return };
    let Some(path) = area.take_player_combat_path(player) else { return };
    let walker = &mut slot.walker;
    let old = walker.path.room;
    walker.adopt_combat_path(game, index, path);
    if old != walker.path.room {
        walker.room_link = crate::unit_guids::next_room_link();
        game.clients[index].unit_room = walker.path.room.map(|room| room as u32);
        area.st.units[player as usize].sync_player_room(game.clients[index].unit_room);
        let act = state.client_act(index);
        let players = players(state.slots, game, area, &state.act_slot(act).world);
        let path = &mut state.slots[index].as_mut().expect("active slot").walker.path;
        transition::update_player_path_visibility(game, Some(area), &players, index, path);
    }
}

/// Follow positions written by other area movement.
fn sync_walker_position(state: &mut FrameState<'_>, area: &Area, game: &mut Game, index: usize) {
    let act = state.client_act(index);
    let Some(slot) = state.slots[index].as_mut() else { return };
    let walker = &mut slot.walker;
    let Some(unit) = game.clients[index].unit else { return };
    let at = [unit.position.0 as u16, unit.position.1 as u16];
    if at == walker.path.subtile() {
        return;
    }
    let room_before = walker.path.room;
    let act_slot = state.acts[usize::from(act)].as_ref().expect("act slot loaded");
    let room = act_slot
        .world
        .room_at([i32::from(at[0]), i32::from(at[1])])
        .map(|local| act_slot.world.global_room(local))
        .or(room_before);
    let sp1 = kept_sp1(game, index, &walker.path);
    walker.path = DynamicPath::new_player(at[0], at[1], room, PLAYER_SIZE);
    walker.path.room = room;
    walker.path.target = sp1;
    if room != room_before && let Some(new) = room {
        walker.room_link = crate::unit_guids::next_room_link();
        let players = players(state.slots, game, area, &act_slot.world);
        transition::update_room_client_visibility_with_area(game, Some(area), &players, index, room_before, new);
    }
}

/// Advance each player once. Finish pickups and object interactions in the
/// movement callback so a retry sees the collision map at arrival.
fn advance_walkers(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game) -> io::Result<Vec<WalkRequest>> {
    // A hit before the walk pass can finish against a wall without changing
    // cells. Take that stopped path before considering the interrupted walk.
    if !area.st.combat.knockback_ended.is_empty() {
        for index in 0..state.slots.len() {
            sync_combat_path(state, area, game, index);
        }
    }
    let mut area_arrivals = Vec::new();
    let mut warp_arrivals = Vec::new();
    let mut motions = Vec::new();
    for index in 0..state.slots.len() {
        let Some(slot) = state.slots[index].as_mut() else { continue };
        let mode = area.player_mode_mut(index).map(|mode| *mode);
        let walker = &mut slot.walker;
        // If the area relocated the player (teleport, knockback) since the last pass,
        // drop any stale walk path so the next block re-anchors `walker.path` to `unit.position`.
        let area_moved = game.clients[index].unit.is_some_and(|unit| {
            [unit.position.0 as u16, unit.position.1 as u16] != walker.path.subtile()
        });
        // An attack, cast, hit reaction, block or death can interrupt movement.
        if area_moved || (walker.moving.is_some() && mode != walker.moving) {
            walker.interrupt_motion();
        }
        if area_moved {
            sync_walker_position(state, area, game, index);
        } else if walker.moving.is_some() {
            motions.push((walker.motion_link, index));
        }
    }

    // Each step changes the collision map for the next callback. Snapshot the
    // newest-first order before a stamina change can relink a moving player.
    motions.sort_unstable_by_key(|&(link, _)| std::cmp::Reverse(link));
    for (_, index) in motions {
        let act = state.client_act(index);
        let Some(slot) = state.slots[index].as_mut() else { continue };
        let walker = &mut slot.walker;
        let room_before = walker.path.room;
        let act_world = &state.acts[usize::from(act)].as_ref().expect("act slot loaded").world;
        // Running outside town drains stamina. Switch to walking at zero.
        if walker.moving == Some(pmode::RUN)
            && !live_world_cmds::drain_walker_stamina(act_world, area, game, index, room_before)
        {
            let velocity = start_movement_velocity(area, index, pmode::WALK);
            walker.link_motion();
            walker.set_motion(area, game, index, pmode::WALK, velocity);
        } else {
            // A missile can chill a player before this step.
            walker.refresh_velocity(area, index);
        }
        // Keep walking if the target disappears.
        let target = if let Some(guid) = walker.target {
            act_world.object(guid).map(|obj| object_target(act_world, obj))
        } else if let Some((unit_type, guid)) = walker.entity_target {
            live_world_cmds::resolve_walk_target(act_world, area, unit_type, guid)
        } else {
            None
        };
        if (walker.target.is_some() || walker.entity_target.is_some()) && target.is_none() {
            walker.path.set_target(None);
        }
        let prev_act = area.st.map.active_act;
        area.st.map.active_act = Some(act);
        let moving = walker.path.advance_unit_along_path(
            &mut PathEnv { map: area.map_mut(), target, owner_collision_removable: true, can_be_in_town: true, seed: None },
            0x400,
        );
        area.st.map.active_act = prev_act;
        walker.do_update |= walker.path.take_owner_update();
        let room_changed = walker.path.room != room_before;
        if room_changed {
            walker.room_link = crate::unit_guids::next_room_link();
            area.transfer_walker(game, index, walker.path.room);
        }
        let [x, y] = walker.path.subtile();
        if let Some(unit) = game.clients[index].unit.as_mut() {
            unit.position = (u32::from(x), u32::from(y));
        }
        mirror_walk_path(area, game, index, &walker.path);
        if room_changed && walker.path.room.is_some() {
            let players = players(state.slots, game, area, act_world);
            let path = &mut state.slots[index].as_mut().expect("active slot").walker.path;
            transition::update_player_path_visibility(game, Some(area), &players, index, path);
        }
        area.record_player_step(index, [x, y]);
        let Some(slot) = state.slots[index].as_mut() else { continue };
        let walker = &mut slot.walker;
        let arrived = !moving;
        let mut interaction = None;
        if arrived {
            walker.moving = None;
            let idle = area.player_idle_mode(walker.path.room);
            if let Some(mode) = area.player_mode_mut(index)
                && matches!(*mode, pmode::WALK | pmode::TOWN_WALK | pmode::RUN)
            {
                *mode = idle;
            }
            if walker.target.take().is_some() {
                walker.path.set_target(None);
            }
            if walker.entity_target.take().is_some() {
                walker.path.set_target(None);
            }
            if let Some(request) = area.st.pending_interacts.remove(&index) {
                walker.warp_target = None;
                match (request.unit_type, request.action) {
                    (crate::item::pickup::UNIT_ITEM | portal::UNIT_OBJECT, WalkAction::Interact { .. }) => interaction = Some(request),
                    _ => area_arrivals.push(request),
                }
            } else if let Some(guid) = walker.warp_target.take() {
                walker.path.set_target(None);
                warp_arrivals.push((index, guid));
            }
        }
        if arrived || walker.do_update {
            walker.stage_mode(index, act_world, area, game);
        }
        if let Some(request) = interaction {
            retry_interact(state, area, game, request)?;
        }
    }
    for (index, guid) in warp_arrivals {
        interact_warp(state, area, game, index, guid)?;
    }
    Ok(area_arrivals)
}

/// Sample movement at the room update. A later command can move a teleported
/// player again, and a step or pickup can move or remove a tracked target.
fn refresh_move_targets(state: &FrameState<'_>, area: &Area, game: &mut Game) {
    for &index in &game.update_list {
        let Some(slot) = &state.slots[index] else { continue };
        let client = &mut game.clients[index];
        if client.teleported.is_some() {
            client.teleported = Some(portal::reassign(client.guid, slot.walker.path.subtile()));
        }
        // The room visit reports the current mode once. A reaction after this
        // step replaces its announcement, but a life change alone does not.
        if client.mode_message.is_some() && !area.st.rules.native_d2r
            && area.st.units.iter().any(|unit| {
                unit.client == Some(index) && unit.do_update
                    && !matches!(unit.mode, pmode::WALK | pmode::TOWN_WALK | pmode::RUN)
            })
        {
            client.mode_message = None;
            client.mode_near_target = None;
            continue;
        }
        // A hit or heal after arrival can change the life shown in the stop
        // without replacing neutral. Sample it at the same time as a reveal.
        if !area.st.rules.native_d2r && client.mode_message.is_some() && slot.walker.moving.is_none() {
            let stop = slot.walker.stop_to_others(client);
            client.mode_message = Some(ModeMessage { owner: None, others: Some(stop) });
            client.mode_near_target = None;
            continue;
        }
        let Some((_, fallback)) = client.mode_near_target.take() else { continue };
        let world = &state.act_slot(state.client_act(index)).world;
        if let Some((_, room)) = slot.walker.move_target(game.clients[index].guid, world, area, game) {
            game.clients[index].mode_near_target = Some((room, fallback));
        } else if let Some(message) = &mut game.clients[index].mode_message {
            message.others = Some(fallback);
        }
    }
}

/// Followers need the saved destination even when the reachable endpoint differs.
/// The 0x95 and 0x96 velocity bytes still use the current target (SP1).
fn mirror_walk_path(area: &mut Area, game: &mut Game, index: usize, path: &DynamicPath) {
    area.mirror_player_path(index, path);
    if let Some(unit) = game.clients[index].unit.as_mut() {
        unit.path_sp1 = Some((u32::from(path.target[0]), u32::from(path.target[1])));
    }
}

/// Preserve the vitals target when relocating the path origin. Only a new destination changes SP1.
fn kept_sp1(game: &Game, index: usize, path: &DynamicPath) -> [u16; 2] {
    game.clients[index]
        .unit
        .and_then(|unit| unit.path_sp1)
        .map_or(path.target, |(x, y)| [x as u16, y as u16])
}

/// Approaches and exit walks requested by the world.
fn start_move(
    walker: &mut Walker,
    area: &mut Area,
    game: &mut Game,
    index: usize,
    mode: u32,
    target: [u16; 2],
    object: Option<(&World<'_>, &WorldObject)>,
) -> bool {
    let current = area.player_mode_mut(index).copied();
    let destination = if let Some((world, object)) = object {
        if current.is_none() || !area.interaction_move_gate(index) {
            return false;
        }
        crate::item::walk::cancel(&mut area.st, index);
        Destination::Unit(TargetRef { kind: UnitKind::Object, id: object.guid }, object_target(world, object))
    } else {
        if !matches!(current, None | Some(pmode::NEUTRAL | pmode::TOWN_NEUTRAL | pmode::WALK | pmode::RUN | pmode::TOWN_WALK))
            && !area.player_move_gate(index, mode)
        {
            return false;
        }
        Destination::Point(target)
    };
    start_path(walker, area, game, index, mode, destination)
}

enum Destination {
    Point([u16; 2]),
    Unit(TargetRef, PathTarget),
}

fn human_movement_velocity(area: &Area, player: &crate::monster::live::Unit, mode: u32) -> Option<i32> {
    let percent = area.st.combat.human_movement_percent(player)?;
    let movement = area.st.loot.as_ref().and_then(|loot| loot.data.class_movement(player.class_id));
    Some(movement.unwrap_or(BASE_MOVEMENT).velocity(mode == pmode::RUN, percent))
}

fn start_movement_velocity(area: &mut Area, index: usize, mode: u32) -> i32 {
    area.apply_form_motion(index, mode)
        .map(|m| m.velocity)
        .or_else(|| {
            let player = area.st.units.iter().find(|u| u.client == Some(index))?;
            human_movement_velocity(area, player, mode)
        })
        .unwrap_or_else(|| BASE_MOVEMENT.velocity(mode == pmode::RUN, 100))
}

/// After the order passes interruption and cancellation, replace the path even if it has no steps.
fn start_path(walker: &mut Walker, area: &mut Area, game: &mut Game, index: usize, mode: u32, destination: Destination) -> bool {
    walker.target = None;
    walker.entity_target = None;
    walker.warp_target = None;
    let target = match destination {
        Destination::Unit(unit, target) => {
            walker.path.set_target(Some(unit));
            Some(target)
        }
        Destination::Point([x, y]) => {
            walker.path.set_target(None);
            walker.path.set_sp1(x, y);
            None
        }
    };
    walker.path.restore_velocity_and_path_type();
    // Choose the walk animation once, from the path origin. Portal exits start in the
    // landing room, and a run without stamina follows the same rule as a walk.
    let mode = if mode == pmode::RUN && live_world_cmds::player_stamina(area, game, index) != 0 {
        pmode::RUN
    } else if area.st.map.room_in_town(walker.path.room) {
        pmode::TOWN_WALK
    } else {
        pmode::WALK
    };
    let prev_act = area.st.map.active_act;
    if let Some(room) = walker.path.room {
        area.st.map.active_act = Some(area.st.map.room_act(room));
    }
    let found = walker.path.calculate_path(
        &mut PathEnv {
            map: area.map_mut(),
            target,
            owner_collision_removable: true,
            can_be_in_town: true,
            seed: None,
        },
        false,
    );
    area.st.map.active_act = prev_act;
    mirror_walk_path(area, game, index, &walker.path);
    if found == 0 {
        walker.moving = None;
        walker.path.set_target(None);
        area.player_set_idle(index);
        // Even a return to the same idle mode links the player before later room updates.
        frame::link_unit(game, index);
        return false;
    }
    let velocity = start_movement_velocity(area, index, mode);
    walker.link_motion();
    walker.set_motion(area, game, index, mode, velocity);
    frame::link_unit(game, index);
    true
}

/// Consume the interaction once, even if the retry starts a new path.
fn retry_interact(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, request: WalkRequest) -> io::Result<()> {
    sync_combat_path(state, area, game, request.client);
    if matches!(request.action, WalkAction::Skill { .. }) {
        area.retry_interact(game, request);
        return Ok(());
    }
    let index = request.client;
    let result = if request.unit_type == portal::UNIT_OBJECT {
        sync_walker_position(state, area, game, index);
        interact_object(state, area, game, index, request.guid, request.to_cursor())
    } else {
        live_world_approach::interact(state, area, game, request);
        Ok(())
    };
    area.st.pending_interacts.remove(&index);
    result?;
    // A non-skill retry still completes the original movement callback. Finish
    // the mode active after the retry, including a Kick started by the object.
    if let Some(slot) = state.slots[index].as_mut()
        && slot.walker.moving.is_some()
    {
        // Keep the points and velocity of a replacement route or portal exit.
        slot.walker.interrupt_motion();
        area.player_set_idle(index);
    } else if request.unit_type == portal::UNIT_OBJECT && area.player_mode_mut(index).copied() == Some(pmode::KICK) {
        area.finish_player_animation(index);
    } else {
        return Ok(());
    }
    // The final idle update replaces the stop staged by the walker.
    game.clients[index].mode_message = None;
    game.clients[index].mode_near_target = None;
    Ok(())
}

/// Stop and operate an unobstructed object within reach. Otherwise run toward it and retry on
/// arrival if it is within 50 subtiles.
fn interact_object(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize, guid: u32, to_cursor: bool) -> io::Result<()> {
    let act = state.client_act(index);
    let Some(slot) = state.slots[index].as_ref() else { return Ok(()) };
    let Some(room) = slot.walker.path.room else { return Ok(()) };
    let at = slot.walker.path.subtile().map(i32::from);
    let (base, count, local_room) = {
        let act_slot = state.act_slot(act);
        let Some(local) = act_slot.world.local_room(room) else { return Ok(()) };
        (act_slot.room_base, act_slot.world.rooms.len(), local)
    };
    let decision = area.map_mut().with_act_slice(base, count, act, |map| {
        state.act_slot(act).world.interact_or_walk(map, guid, local_room, at)
    });
    match decision {
        // Ignore invalid parameters or an unavailable target.
        Err(reason) => {
            eprintln!("live world: interact with object {guid}: {reason}");
            Ok(())
        }
        Ok(false) => {
            let world = &state.acts[usize::from(act)].as_ref().expect("act slot loaded").world;
            let Some(object) = world.object(guid).cloned() else { return Ok(()) };
            let slot = state.slots[index].as_mut().expect("checked above");
            let target = object.position.map(|v| v as u16);
            if start_move(&mut slot.walker, area, game, index, pmode::RUN, target, Some((world, &object))) {
                slot.walker.target = Some(guid);
            }
            // Even a refused mode change replaces the interaction, leaving the old path intact.
            area.st.pending_interacts.insert(index, WalkRequest::interact(index, portal::UNIT_OBJECT, guid, to_cursor));
            Ok(())
        }
        Ok(true) => {
            // End the route now. The movement callback still owns the final
            // subtile snap, idle transition and any pending interaction.
            if let Some(slot) = state.slots[index].as_mut() {
                slot.walker.path.zero_path_points_size();
            }
            operate_world_object(state, area, game, index, guid)
        }
    }
}

/// Take stairs within four subtiles. From five to fifty subtiles, approach the warp first.
fn interact_warp(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize, guid: u32) -> io::Result<()> {
    use crate::world::warp_tile::{WarpInteract, check_warp_distance};
    let act = state.client_act(index);
    let Some(slot) = state.slots[index].as_ref() else { return Ok(()) };
    let at = slot.walker.path.subtile().map(i32::from);
    let Some(warp) = state.act_slot(act).world.warp(guid) else { return Ok(()) };
    match check_warp_distance(at, warp.position) {
        WarpInteract::TooFar => Ok(()),
        WarpInteract::Walk { target } => {
            let mode = area.player_mode_mut(index).map(|mode| *mode);
            if !matches!(mode, Some(pmode::NEUTRAL | pmode::TOWN_NEUTRAL | pmode::WALK | pmode::TOWN_WALK | pmode::RUN)) {
                return Ok(());
            }
            let slot = state.slots[index].as_mut().expect("checked above");
            if start_move(&mut slot.walker, area, game, index, pmode::RUN, target.map(|v| v as u16), None) {
                crate::item::walk::cancel(&mut area.st, index);
                slot.walker.warp_target = Some(guid);
            }
            Ok(())
        }
        WarpInteract::TakeStairs => take_stairs_now(state, area, game, index, guid),
    }
}

/// Check quest access to the destination, relocate the player and send the exit walk (0x0D) using
/// the warp's exit offsets.
fn take_stairs_now(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize, guid: u32) -> io::Result<()> {
    use crate::world::warp_tile::{stairs_quest_gate_blocked, take_stairs};
    let act = state.client_act(index);
    let Some(slot) = state.slots[index].as_mut() else { return Ok(()) };
    let (base, count, unit_level) = {
        let act_slot = state.acts[usize::from(act)].as_ref().expect("act slot loaded");
        let unit_level = slot.walker.path.room.and_then(|r| act_slot.world.local_room(r)).map(|local| act_slot.world.rooms[local].level);
        (act_slot.room_base, act_slot.world.rooms.len(), unit_level)
    };
    slot.walker.moving = None;
    slot.walker.target = None;
    slot.walker.entity_target = None;
    slot.walker.warp_target = None;
    slot.walker.path.set_target(None);
    slot.walker.path.zero_path_points_size();
    state.act_slot_mut(act).world.pull_room_seeds(area);
    let landing = area.map_mut().with_act_slice(base, count, act, |map| {
        take_stairs(&mut state.act_slot_mut(act).world, map, guid, PLAYER_SIZE)
    })?;
    state.act_slot(act).world.push_rooms(area);
    let Some(mut landing) = landing else { return Ok(()) };
    if !landing.spawns.is_empty() {
        for spawn in &mut landing.spawns {
            spawn.room += base as u32;
        }
        let player_count = state.slots.iter().flatten().count();
        let act_slot = state.acts[usize::from(act)].as_mut().expect("act slot loaded");
        hand_spawns_for_act(act_slot, area, game, &landing.spawns, player_count, &mut state.error);
    }
    // Special levels require quest progress.
    if area.quests().is_some_and(|quests| {
        stairs_quest_gate_blocked(quests, unit_level, landing.source_level, landing.dest_level)
    }) {
        return Ok(());
    }
    relocate(state, area, game, index, base + landing.room, landing.point)?;
    let final_x = (landing.point[0] + landing.exit_walk[0]) as u16;
    let final_y = (landing.point[1] + landing.exit_walk[1]) as u16;
    if let Some(slot) = state.slots[index].as_mut() {
        start_move(&mut slot.walker, area, game, index, pmode::WALK, [final_x, final_y], None);
    }
    let life = life_percent(&game.clients[index]);
    let packet = ServerMessage::Cast(CastPacket::PlayerHit {
        unit_type: PLAYER_UNIT_TYPE,
        unit_id: game.clients[index].guid,
        hit_class: 1,
        x: final_x,
        y: final_y,
        hit_type: 0,
        life,
    })
    .encode();
    game.clients[index].queue_packet(&packet);
    Ok(())
}

/// Snapshot the object's room before the first crossing can populate more rooms.
fn take_room_stairs(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, stairs: crate::world::object_effects::RoomStairs) -> io::Result<()> {
    let client = stairs.client;
    if state.slots.get(client).is_none_or(Option::is_none) {
        return Ok(());
    }
    let act = state.client_act(client);
    let world = &state.act_slot(act).world;
    let Some(local) = world.local_room(stairs.room as usize) else { return Ok(()) };
    for warp in world.room_warps(local).into_iter().rev() {
        take_stairs_now(state, area, game, client, warp.guid)?;
    }
    if stairs.release_room {
        state.act_slot_mut(act).world.portal_hold[local] = false;
    }
    Ok(())
}

/// Resolve player object interactions using the host's world and inventory state.
fn queued_object_operates(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game) {
    if state.error.is_some() {
        return;
    }
    for (unit, guid) in std::mem::take(&mut area.st.combat.summon.object_operates) {
        let Some(index) = area.st.units.get(unit as usize).and_then(|unit| unit.client) else { continue };
        let act = state.client_act(index);
        if state.act_slot(act).world.object(guid).is_some()
            && let Err(error) = operate_world_object(state, area, game, index, guid)
        {
            state.error = Some(error);
            break;
        }
    }
}

/// The quest sends a fixed phase to Act II clients. The running clock starts at its
/// own phase and supplies subsequent cycle updates and act loads.
fn apply_sun_request(env: &mut ActEnvironment, request: &Request) -> bool {
    match request {
        Request::TaintedSunBegin => env.tainted_sun_begin(),
        Request::TaintedSunEnd => env.tainted_sun_end(),
        _ => return false,
    }
    true
}

/// Apply the same player checks to direct clicks, approaches and Telekinesis.
fn operate_world_object(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize, guid: u32) -> io::Result<()> {
    let act = state.client_act(index);
    let Some(room) = state.slots[index].as_ref().and_then(|slot| slot.walker.path.room) else { return Ok(()) };
    let (base, count, in_town) = {
        let act_slot = state.act_slot_mut(act);
        act_slot.world.frame = game.frame;
        let in_town = act_slot
            .world
            .local_room(room)
            .is_some_and(|local| TOWN_LEVELS.contains(&act_slot.world.rooms[local].level));
        (act_slot.room_base, act_slot.world.rooms.len(), in_town)
    };
    let player_guid = game.clients[index].guid;
    // Well healing uses the player's state before activation and applies afterward.
    let well_preview = area.well_preview(game, index);
    let mut well = None;
    // The stash permits a cursor item even though it rejects other busy states.
    let cutscene_pending = state
        .slots
        .get(index)
        .and_then(Option::as_ref)
        .is_some_and(|slot| slot.cutscene_pending)
        || area
            .quests()
            .and_then(|q| q.player_by_client(index).map(|p| q.players[p].cutscene_pending))
            .unwrap_or(false);
    let (interacting, hand_item, has_gem) = area.st.loot.as_ref().and_then(|loot| {
        let inventory = loot.inventories.iter().find(|inventory| inventory.client == index)?;
        let has_gem = inventory.items.iter().any(|item| loot.data.tables.is_a(item.class_id, crate::item::tables::item_type::GEM));
        Some((inventory.interact.is_some(), inventory.hand_item().is_some(), has_gem))
    }).unwrap_or_default();
    // Trap monsters draw from the room seeds shared with live AI.
    state.act_slot_mut(act).world.pull_room_seeds(area);
    let mut loot = area.st.loot.as_mut();
    let mut key_packets = Vec::new();
    let mut use_key = || loot.as_mut().is_some_and(|loot| consume_key(loot, index, player_guid, &mut key_packets));
    let mut context = crate::world::object_ops::OperateContext {
        client: index,
        player_guid,
        player_class: game.clients[index].class,
        hand_item,
        trade_busy: interacting || cutscene_pending,
        in_town,
        // Door toggles use elapsed milliseconds even when several frames run back to back.
        tick: area.st.ai.host_tick(),
        has_gem,
        consume_key: &mut use_key,
        apply_well_healing: &mut |heal| {
            well = Some(heal);
            well_preview.is_some_and(|preview| preview.heals(heal))
        },
    };
    let world = &mut state.act_slot_mut(act).world;
    let outcome = area.st.map.with_act_slice(base, count, act, |map| world.operate_object(map, guid, &mut context))?;
    drop(context);
    // An approach can open a menu after frame preparation but before monster timers.
    area.set_object_interaction(index, world.interact_info(index).is_some());
    if outcome.portal {
        return operate_portal(state, area, game, index, guid);
    }
    if outcome.kick.is_some() {
        state.act_slot(act).world.push_rooms(area);
    }
    live_world_act::sync_waypoints_from_act(state.acts, state.waypoints, index, act);
    // Send key and well updates during activation.
    if let Some(heal) = well.filter(|_| well_preview.is_some()) {
        key_packets.extend(area.apply_well_healing(game, index, heal));
    }
    for packet in &key_packets {
        game.clients[index].queue_packet(packet);
    }
    // Attach the event sound to the attacker.
    for &sound in &outcome.sounds {
        area.attach_player_event_sound(game, index, u16::from(sound), true);
    }
    for packet in &outcome.packets {
        game.clients[index].queue_packet(packet);
    }
    // Apply drops, shrine effects, blasts and quest rewards. Opening the stash refreshes book
    // quantities (0x22) after 0x77 0x10.
    let first_drop = area.st.loot.as_ref().map_or(0, |loot| loot.items.len());
    use crate::world::object_effects::ObjectTravel;
    let trips = crate::world::object_effects::drain_object_requests_with_travel(
        &mut state.acts[usize::from(act)].as_mut().expect("act loaded").world,
        area,
        game,
        state.gate_travel.as_deref_mut(),
    ).map_err(io::Error::from)?;
    // The next command in this frame must already see the landing and exit walk.
    for travel in trips {
        match travel {
            ObjectTravel::Stairs(stairs) => take_room_stairs(state, area, game, stairs)?,
            ObjectTravel::TyraelExit { client, level, packets } => {
                init_level_in_act(state, area, game, client, level, 0)?;
                for (to, packet) in packets {
                    game.clients[to].queue_packet(&packet);
                }
            }
        }
    }
    // An altar interaction can arrive between frames. Restore daylight before the
    // next cycle update, leaving unrelated requests for the usual quest pass.
    if act == 1 && let Some(quests) = area.quests_mut() {
        let env = &mut state.act_slot_mut(act).env;
        quests.requests.retain(|request| !apply_sun_request(env, request));
    }
    // Target the trapped chest with a kick.
    if let Some(kicked) = outcome.kick
        && let Some(object) = state.act_slot(act).world.object(kicked)
    {
        let pos = (object.position[0], object.position[1]);
        area.kick_object(game, index, kicked, pos);
    }
    crate::world::host::flush_object_updates(&mut state.act_slot_mut(act).world, game);
    // Quest chests open before dropping their rewards. Rolls made before an
    // opening already have their earlier mark. Preserve both across later clicks.
    if let Some(loot) = area.st.loot.as_mut() {
        loot.mark_treasure_since(first_drop, crate::egress::frame::link_mark(game));
    }
    if let Some(player_move) = outcome.player_move {
        operate_player_move(state, area, game, index, player_move)?;
        crate::world::host::flush_object_updates(&mut state.act_slot_mut(act).world, game);
    }
    Ok(())
}

/// Use the first key in the main inventory and report success. After stack usage updates, send 0x3E
/// (stat 0x46) for a reduced stack or 0x9D action 5 for the last key.
fn consume_key(loot: &mut crate::item::ground::Loot, client: usize, player_guid: u32, packets: &mut Vec<Vec<u8>>) -> bool {
    use crate::item::{generate::stat, stack, tables::item_type};
    let data = Arc::clone(&loot.data);
    let tables = &data.tables;
    let inventory = loot.inventory(client);
    inventory.send_stackable_usage_packets();
    packets.append(&mut inventory.direct);
    let Some(index) = inventory.items.iter().position(|item| {
        tables.is_a(item.class_id, item_type::KEY)
            && item.mode == crate::item::generate::mode::CONTAINER
            && item.page == crate::item::pickup::PAGE_INVENTORY
    }) else {
        return false;
    };
    let key = &mut inventory.items[index];
    if stack::current(key, stat::QUANTITY) - 1 > 0 {
        key.set(stat::QUANTITY, key.stat(stat::QUANTITY).wrapping_sub(1));
        packets.push(stack::update_item_stats(key.guid, true, stat::QUANTITY, stack::current(key, stat::QUANTITY) as u32, 0));
        return true;
    }
    // The last key leaves storage with its previous page, even if it was
    // withdrawn from the stash several frames ago.
    let guid = key.guid;
    key.page = key.previous_page;
    let packet = crate::item::serialize::item_unit_packet(
        tables,
        key,
        5,
        crate::item::generate::flag::REMOVED,
        (crate::item::pickup::UNIT_PLAYER, player_guid),
    );
    match packet {
        Some(packet) => packets.push(packet),
        None => loot.unported.push((guid, "item serialization (affix stat lists)")),
    }
    let removed = {
        let inventory = loot.inventory(client);
        let removed = inventory.items.remove(index);
        inventory.updates.retain(|&(g, _)| g != guid);
        removed
    };
    loot.cancel_item_replenish(&removed);
    true
}

/// Relocate to a global room ID, reveal it (0x07), flag the teleport and refresh visibility. The
/// client changes rooms on its next update.
fn relocate(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize, room: usize, point: [i32; 2]) -> io::Result<()> {
    let act = state.client_act(index);
    let prev_act = area.st.map.active_act;
    area.st.map.active_act = Some(act);
    let map = area.map_mut();
    let mut target = point;
    let room = free_coords::with_neighbour_rooms(map, Some(room), &mut target, portal::PLAYER_SIZE, RELOCATE_MASK, false);
    let Some(room) = room else {
        area.st.map.active_act = prev_act;
        return Err(io::Error::other("ServerUnitRelocateUnit found no free coordinates (the portal operate halts)"));
    };
    let Some(slot) = state.slots[index].as_mut() else {
        area.st.map.active_act = prev_act;
        return Ok(());
    };
    let walker = &mut slot.walker;
    let old = walker.path.room;
    let moved = walker.path.move_unit_to_position(map, Some(room), target);
    area.st.map.active_act = prev_act;
    if !moved {
        return Err(io::Error::other("PathGetCollisionMaskAt refused the relocation (the portal operate halts)"));
    }
    let new = walker.path.room.unwrap_or(room);
    let [x, y] = walker.path.subtile();
    // Preserve SP1 until the exit walk sets a new target.
    let sp1 = kept_sp1(game, index, &walker.path);
    if old != Some(new) {
        walker.room_link = crate::unit_guids::next_room_link();
    }
    // Reveal the destination directly to the player.
    let world = &state.act_slot(act).world;
    if let Some(local_room) = world.local_room(room) {
        let packet = transition::map_reveal(world, local_room);
        game.clients[index].queue_packet(&packet);
    }
    frame::link_unit(game, index);
    let guid = game.clients[index].guid;
    let client = &mut game.clients[index];
    client.teleported = Some(portal::reassign(guid, [x, y]));
    client.unit_room = Some(new as u32);
    if let Some(unit) = client.unit.as_mut() {
        unit.position = (u32::from(x), u32::from(y));
        unit.path_sp1 = Some((u32::from(sp1[0]), u32::from(sp1[1])));
    }
    // Collision has moved. A missile can kill a monster before the next player sync.
    if let Some(unit) = area.st.units.iter_mut().find(|unit| unit.client == Some(index)) {
        unit.pos = (i32::from(x), i32::from(y));
        unit.sync_player_room(client.unit_room);
    }
    // New observers see the landing position with the incoming animation
    // and target. The exit walk is a separate, later mode change.
    if old != Some(new) {
        let players = players(state.slots, game, area, world);
        let path = &mut state.slots[index].as_mut().expect("active slot").walker.path;
        transition::update_player_path_visibility(game, Some(area), &players, index, path);
    }
    state.slots[index].as_mut().expect("active slot").walker.interrupt_motion();
    if let Some(mode) = area.player_mode_mut(index)
        && matches!(*mode, pmode::WALK | pmode::TOWN_WALK | pmode::RUN)
    {
        *mode = pmode::NEUTRAL;
    }
    area.record_player_relocation(index, (target[0], target[1]));
    area.teleport_player_pets(Some(game), index, (i32::from(x), i32::from(y)), new as u32);
    Ok(())
}

/// Find a spawn in the current act using the player's size and spawn type. Without a spawn room the
/// player stays in place.
fn init_level_in_act(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize, level: i32, spawn_type: i32) -> io::Result<()> {
    let act = state.client_act(index);
    let act_slot = state.acts[usize::from(act)].as_mut().expect("act slot loaded");
    let (base, count) = (act_slot.room_base, act_slot.world.rooms.len());
    let world = &mut act_slot.world;
    world.pull_room_seeds(area);
    let spawned = area.map_mut().with_act_slice(base, count, act, |map| world.init_level(map, level, spawn_type, PLAYER_SIZE))?;
    world.push_rooms(area);
    if let Some((local_room, point)) = spawned {
        relocate(state, area, game, index, base + local_room, point)?;
    }
    Ok(())
}

/// Apply the movement requested by an object activation.
fn operate_player_move(
    state: &mut FrameState<'_>,
    area: &mut Area,
    game: &mut Game,
    index: usize,
    player_move: crate::world::object_ops::PlayerMove,
) -> io::Result<()> {
    use crate::world::object_ops::{PAD_WARP_SIZE, PlayerMove};
    let act = state.client_act(index);
    match player_move {
        PlayerMove::TakeStairs { warp } => take_stairs_now(state, area, game, index, warp),
        PlayerMove::WarpToObject { room, position } => {
            let global_room = state.act_slot(act).world.global_room(room);
            let prev_act = area.st.map.active_act;
            area.st.map.active_act = Some(act);
            let mut point = position;
            let free = free_coords::with_neighbour_rooms(area.map_mut(), Some(global_room), &mut point, PAD_WARP_SIZE, RELOCATE_MASK, false);
            area.st.map.active_act = prev_act;
            if free.is_none() {
                return Ok(());
            }
            // The relocation searches its own free point from the pad's room; a failure ends
            // the warp without the reveal.
            if relocate(state, area, game, index, global_room, point).is_err() {
                return Ok(());
            }
            let world = &state.act_slot(act).world;
            let packet = transition::map_reveal(world, room);
            game.clients[index].queue_packet(&packet);
            frame::link_unit(game, index);
            Ok(())
        }
        PlayerMove::SpawnInLevel { level } => {
            if crate::quest::act_of_level(level) != act {
                eprintln!("live world: ObjectActivatePortalObject into level {level} of another act is not hosted");
                return Ok(());
            }
            let act_slot = state.acts[usize::from(act)].as_mut().expect("act slot loaded");
            let (base, count) = (act_slot.room_base, act_slot.world.rooms.len());
            let world = &mut act_slot.world;
            world.pull_room_seeds(area);
            let spawned = area.map_mut().with_act_slice(base, count, act, |map| world.init_level(map, level, 0, PLAYER_SIZE))?;
            world.push_rooms(area);
            let Some((local_room, mut point)) = spawned else {
                return Err(io::Error::other("ObjectActivatePortalObject: SpawnUnit found no room (halt 0xfcd)"));
            };
            let prev_act = area.st.map.active_act;
            area.st.map.active_act = Some(act);
            let free = free_coords::with_neighbour_rooms(area.map_mut(), Some(base + local_room), &mut point, PLAYER_SIZE, RELOCATE_MASK, false);
            area.st.map.active_act = prev_act;
            match free {
                Some(room) => relocate(state, area, game, index, room, point),
                None => Ok(()),
            }
        }
        PlayerMove::ArcanePortal { level, spawn_type, from_level } => {
            if crate::quest::act_of_level(level) != act {
                return Ok(());
            }
            init_level_in_act(state, area, game, index, level, spawn_type)?;
            if let Some(quests) = area.quests_mut() {
                crate::quest::a2q4::set_object_operate_state(quests, from_level);
            }
            Ok(())
        }
    }
}

/// Resolving either end of a portal can bring its partner's room back into play.
pub(crate) fn hand_portal_spawns(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    guid: u32,
    spawns: &mut [crate::monster::live::SpawnSpec],
    player_count: usize,
) -> io::Result<()> {
    world.push_rooms(area);
    let mut error = None;
    if !spawns.is_empty() || !world.restored.is_empty() {
        for spawn in spawns.iter_mut() {
            spawn.room += world.room_base as u32;
        }
        hand_room_spawns(world, area, game, spawns, player_count, &mut error);
    }
    world.restore_portal_items(area, guid, game);
    error.map_or(Ok(()), Err)
}

/// Operate the portal and apply the temporary portal state to the traveler.
fn operate_portal(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize, guid: u32) -> io::Result<()> {
    let act = state.client_act(index);
    if state.act_slot(act).world.object(guid).is_some_and(|portal| portal.is_owned_red_portal())
        && area.st.units.iter().any(|unit| unit.client == Some(index) && unit.state(STATE_JUST_PORTALED))
    {
        return Ok(());
    }
    let Some(slot) = state.slots[index].as_ref() else { return Ok(()) };
    let Some(room) = slot.walker.path.room else { return Ok(()) };
    let (base, count, local_room) = {
        let act_slot = state.act_slot(act);
        let Some(local) = act_slot.world.local_room(room) else { return Ok(()) };
        (act_slot.room_base, act_slot.world.rooms.len(), local)
    };
    let player_guid = game.clients[index].guid;
    let (record, expansion) = match area.quests() {
        Some(quests) => (
            quests.player_by_client(index).and_then(|player| player_record(quests, player)).map(|record| record.to_vec()),
            quests.expansion,
        ),
        None => (None, false),
    };
    let record = record.unwrap_or_else(|| game.clients[index].quest_record.clone());
    let parties: Vec<(u32, u16)> = game.clients.iter().map(|client| (client.guid, client.party_id)).collect();
    let party = |guid: u32| parties.iter().find(|entry| entry.0 == guid).map(|entry| entry.1);
    let hostile = portal::Hostility {
        delay_tick: game.clients[index].hostile_delay_tick,
        has_hostile_player: live_party::has_hostile_player(game, index),
    };
    // A zero timestamp means no hostility was declared. Bypass the five-second delay even during
    // the first five seconds of the frame clock.
    let tick = if hostile.delay_tick == 0 { u32::MAX } else { game.frame.wrapping_mul(40) };
    let mut spawns = Vec::new();
    let loot = area.st.loot.as_mut();
    let outcome = area.st.map.with_act_slice(base, count, act, |map| {
        state.act_slot_mut(act).world.operate_portal(map, loot, index, player_guid, local_room, guid, tick, hostile, &party, &record, expansion, &mut spawns)
    })?;
    let player_count = state.slots.iter().flatten().count();
    if let Err(error) = hand_portal_spawns(&mut state.act_slot_mut(act).world, area, game, guid, &mut spawns, player_count) {
        state.error.get_or_insert(error);
    }
    let (destination, point, entered) = match outcome {
        PortalOperate::Refused(reason) => {
            eprintln!("live world: portal {guid} refused: {reason}");
            // A refusal due to a hostile player is silent.
            if reason != portal::REFUSED_HOSTILE_PLAYER {
                area.attach_player_event_sound(game, index, portal::SOUND_REFUSED, true);
            }
            return Ok(());
        }
        PortalOperate::Destination { room, point, entered } => (room, point, entered),
    };
    if let Some((old_level, new_level)) = entered {
        crate::world::object_effects::on_player_entered_area(&mut state.act_slot_mut(act).world, area, game, index, None, old_level, new_level, false)?;
    }
    let Some(local_dest) = destination else {
        eprintln!("live world: portal {guid} has no destination room");
        return Ok(());
    };
    let global_dest = base + local_dest;
    let mut point = point;
    let prev_act = area.st.map.active_act;
    area.st.map.active_act = Some(act);
    let free = free_coords::with_neighbour_rooms(area.map_mut(), Some(global_dest), &mut point, portal::PLAYER_SIZE, RELOCATE_MASK, false);
    area.st.map.active_act = prev_act;
    let Some(free) = free else {
        eprintln!("live world: portal {guid} has no free destination");
        return Ok(());
    };
    relocate(state, area, game, index, free, point)?;
    area.attach_player_event_sound(game, index, portal::SOUND_ENTER, false);
    // Walk five subtiles along each axis and send 0x0D to the traveler.
    let target = [(point[0] + 5) as u16, (point[1] + 5) as u16];
    if let Some(slot) = state.slots[index].as_mut() {
        let walking = start_move(&mut slot.walker, area, game, index, pmode::WALK, target, None);
        // Replace a staged source mode. A blocked path requests its own idle update
        // from the area, as does a completed approach after the operation returns.
        if game.clients[index].mode_message.take().is_some() {
            game.clients[index].mode_near_target = None;
            if walking {
                let world = &state.acts[usize::from(act)].as_ref().expect("act slot loaded").world;
                slot.walker.stage_mode(index, world, area, game);
            }
        }
    }
    let packet = ServerMessage::Cast(CastPacket::PlayerHit {
        unit_type: PLAYER_UNIT_TYPE,
        unit_id: player_guid,
        hit_class: 1,
        x: target[0],
        y: target[1],
        hit_type: 0,
        life: 0,
    })
    .encode();
    game.clients[index].queue_packet(&packet);
    // Event 1 opens an unpaired or red portal that is still activating. Returning through one's own
    // town portal closes both ends.
    let (closed, _) = area.map_mut().with_act_slice(base, count, act, |map| state.act_slot_mut(act).world.close_after_entry(map, index, guid));
    if !closed.is_empty() {
        portal::owner_returned(area, &closed);
        // A walking interaction can close the pair just before the bosses think.
        area.sync_player_portals(&state.act_slot(act).world);
    }
    // Schedule expiry of the player's portal state after 75 frames.
    area.add_player_timed_state(game, index, STATE_JUST_PORTALED, JUST_PORTALED_FRAMES, (u32::from(PLAYER_UNIT_TYPE), u32::from(PLAYER_UNIT_TYPE)));
    Ok(())
}

/// Transfer pending act-local deletions in insertion order. The area visits each
/// observer's rooms in order and sends the newest deletion in each room first.
fn queue_object_deletes(world: &mut World<'_>, loot: &mut Loot) {
    let base = world.room_base;
    loot.deleted.extend(world.drlg_deletes.drain(..).map(|(room, kind, guid)| (Some((base + room) as u32), kind, guid)));
}

/// At the start of the client update, send removals (0x0A) from adjacent rooms, newest first.
fn send_drlg_deletes(state: &FrameState<'_>, game: &mut Game, index: usize) {
    let act = state.client_act(index);
    let world = &state.act_slot(act).world;
    let rooms = game.clients[index].adjacent_rooms.clone();
    for room in rooms {
        let guids: Vec<u32> = world
            .drlg_deletes
            .iter()
            .rev()
            .filter(|entry| world.global_room(entry.0) == room as usize)
            .map(|entry| entry.2)
            .collect();
        for guid in guids {
            game.clients[index].queue_packet(&WorldObject::remove_packet(guid));
        }
    }
}

/// Follow the unit's room and level in quest state. On level changes run the entry hook before
/// queuing room packets.
fn quest_room_change(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize) -> io::Result<()> {
    let Some(new) = state.slots[index].as_ref().and_then(|slot| slot.walker.path.room) else { return Ok(()) };
    let old = game.clients[index].room.map(|room| room as usize);
    if old == Some(new) {
        return Ok(());
    }
    let old_level = old.and_then(|room| state.room_level(room)).unwrap_or(0);
    let Some(new_level) = state.room_level(new) else { return Ok(()) };
    let act = state.client_act(index);
    crate::world::object_effects::on_player_entered_area(
        &mut state.act_slot_mut(act).world,
        area,
        game,
        index,
        Some(new),
        old_level,
        new_level,
        true,
    )
}

/// Update room membership and check whether a client in state 3 is ready.
fn room_change(state: &mut FrameState<'_>, area: &mut Area, game: &mut Game, index: usize) -> io::Result<()> {
    quest_room_change(state, area, game, index)?;
    if state.slots[index].is_none() {
        return Ok(());
    }
    let act = state.client_act(index);
    let players = players(state.slots, game, area, &state.act_slot(act).world);
    let change = {
        let world = &mut state.act_slot_mut(act).world;
        world.pull_room_seeds(area);
        // The town entry hook sends NPC introductions (0x91).
        let change = transition::update_client_room(world, area, game, &players, index, 0);
        // The rooms the change allocated or freed reach the AI's room table at once.
        world.push_rooms(area);
        change
    };
    change?;
    live_world_act::sync_portal_flags_from_act(state.acts, state.portal_flags, index, act);
    if let Some(global_room) = game.clients[index].room {
        let world = &state.act_slot(act).world;
        if let Some(local) = world.local_room(global_room as usize) {
            game.clients[index].near_rooms_active = world.all_near_rooms_active(local);
        }
    }
    Ok(())
}

/// Hosts load immutable item, hireling, animation and class tables before serving so joins never
/// wait for archive reads. Games share these tables and build their own act layouts from the map
/// seed.
#[derive(Clone)]
pub struct LiveData {
    data_root: DataRoot,
    expansion: bool,
    calendar: Option<crate::terror_zone::Calendar>,
    tohit_factors: Vec<i32>,
    loot: Arc<LootData>,
    hirelings: Arc<HirelingTables>,
    anim: Arc<AnimData>,
    /// Arena settings from row zero.
    arena: frame::ArenaTxt,
    /// The NPC store, gamble and hireling tables (`live_world_npc`).
    npc_tables: Arc<crate::npc::NpcTables>,
    /// Superunique rows for quest kill credit and Baal's throne waves.
    superuniques: Vec<u8>,
}

impl LiveData {
    /// Load tables shared by every act and map seed for these settings.
    pub fn read_world_tables(data_root: &DataRoot, expansion: bool, difficulty: u8) -> io::Result<()> {
        live_world_act::read_world_tables(data_root, expansion, difficulty)
    }

    /// The tables every game of a host with these settings shares, loaded by the first caller while the others wait.
    pub fn shared(data_root: &DataRoot, expansion: bool, difficulty: u8) -> io::Result<Self> {
        static LOADED: Mutex<Vec<LiveData>> = Mutex::new(Vec::new());
        let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(data) = loaded.iter().find(|data| data.fits(data_root, expansion)) {
            return Ok(data.clone());
        }
        let data = Self::load(data_root, expansion, difficulty)?;
        loaded.push(data.clone());
        Ok(data)
    }

    /// The tables do not depend on difficulty, and D2R sources open the full bank regardless of expansion mode.
    fn fits(&self, data_root: &DataRoot, expansion: bool) -> bool {
        &self.data_root == data_root && (data_root.kind != crate::data_source::DataKind::Legacy || self.expansion == expansion)
    }

    pub fn load(data_root: &DataRoot, expansion: bool, _difficulty: u8) -> io::Result<Self> {
        let mut archives = data_root.open(expansion).map_err(io::Error::other)?;
        let calendar = live_world_terror::load(data_root, &mut archives)?;
        let tohit_factors = tohit_factors(&mut archives)?;
        let strings = crate::data_source::strings::StringIds::for_game(&mut archives).map_err(io::Error::other)?;
        let loot = Arc::new(LootData::load_with_strings(&mut archives, &strings)?);
        let hirelings = HirelingTables::load(&mut archives, &strings)?;
        // The players' AnimData records: the class records of their combat arms (`sync_arms`).
        let anim = archives
            .read(ANIMDATA_MEMBER)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("missing {ANIMDATA_MEMBER}")))?;
        let roster = crate::player_classes::PlayerClasses::for_source(&archives);
        let anim = Arc::new(AnimData::parse_for(&anim.bytes, roster)?);
        // Every game starts with arena row zero.
        let arena = archives
            .read_gameplay(r"data\global\excel\arena.bin")
            .map_err(io::Error::other)?
            .and_then(|member| frame::ArenaTxt::from_bin(&member.bytes, 0))
            .unwrap_or_default();
        let npc_tables = crate::npc::NpcTables::load(&mut archives, &loot.tables, &strings)?;
        let superuniques = archives
            .read_gameplay(r"data\global\excel\superuniques.bin")
            .map_err(io::Error::other)?
            .map(|member| member.bytes)
            .unwrap_or_default();
        Ok(Self {
            data_root: data_root.clone(), expansion, calendar, tohit_factors, loot,
            hirelings: Arc::new(hirelings), anim, arena, npc_tables: Arc::new(npc_tables), superuniques,
        })
    }
}

/// `CharStats.txt` ToHitFactor per class.
fn tohit_factors(archives: &mut DataSource) -> io::Result<Vec<i32>> {
    let member = archives
        .read_gameplay(r"data\global\excel\charstats.bin")
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing charstats.bin"))?;
    let (count, rows) = table_records(&member.bytes, "charstats.bin", CHARSTATS_ROW)?;
    Ok((0..count.max(0) as usize)
        .map(|class| {
            let row = &rows[class * CHARSTATS_ROW..][..CHARSTATS_ROW];
            i32::from_le_bytes(row[TO_HIT_FACTOR..TO_HIT_FACTOR + 4].try_into().expect("4 bytes"))
        })
        .collect())
}

pub struct LiveWorld {
    /// Act I is prepared at creation. Other act worlds load on demand.
    acts: [Option<live_world_act::ActSlot>; 5],
    /// Per client index, the act (`0..=4`) currently occupied by that client.
    client_acts: Vec<u8>,
    /// Canonical per-client waypoint records across all loaded acts.
    waypoints: Vec<[u16; 8]>,
    /// Canonical per-client portal flags across all loaded acts.
    portal_flags: Vec<u32>,
    /// Shared game-wide unit GUID counters across all loaded acts, combat and loot.
    shared_guids: UnitGuids,
    area: Area,
    game: Game,
    rng: GameRng,
    /// Index-aligned with `game.clients` and the area's client indices.
    slots: Vec<Option<Slot>>,
    tohit_factors: Vec<i32>,
    /// Death saves the area requested since the last drain.
    death_saves: Vec<Peer>,
    /// The clients a command disconnected since the last drain, with their event's type.
    disconnects: Vec<(Peer, u8)>,
    /// The last save state of each departed seat, for its leave save.
    departed: BTreeMap<Peer, LiveSave>,
    /// The game's difficulty (the save's quest bank).
    difficulty: u8,
    terror: Option<live_world_terror::Rotation>,
    /// The players' trade state, one seat per client index (`live_trade`).
    trade: super::paired_trade::PairedTrade,
    /// Party membership and hostility state.
    party: live_party::PartyControl,
    /// The NPC stores, gambling and hire lists (`live_world_npc`).
    npc: live_world_npc::NpcHost,
    /// Data root and expansion mode used to load additional acts.
    data_root: DataRoot,
    /// The player between staging and commit (`live_world_admission`).
    joining: Option<live_world_admission::Joining>,
    expansion: bool,
    /// Per-client rate limit history for position sync (0x5F).
    sync_warp: live_world_points::SyncWarpState,
    /// One batch per quest save, drained before the frame's queued packets.
    save_file_requests: VecDeque<Vec<(Peer, LiveSave)>>,
    leave_requested: bool,
    /// The off-loop builds of acts not yet resident (`live_world_act`).
    act_builds: live_world_act::ActBuilds,
    /// The Diablo Clone trigger of the game (`live_world_clone`).
    clone_trigger: live_world_clone::CloneTrigger,
    /// Travels waiting for their act's build, in park order (`live_world_act`).
    pending_travel: Vec<live_world_act::PendingTravel>,
    /// Outbound mod-channel messages emitted during the current frame before peer fanout.
    mod_outbox: Vec<d2_mod::OutboundModMessage>,
    /// Encoded outbound `0xEC` mod-channel frames waiting per peer.
    peer_mod_outbox: BTreeMap<Peer, Vec<Vec<u8>>>,
    /// Outbound D2GS packet injections emitted during the current frame before peer fanout.
    packet_injections: Vec<d2_mod::OutboundPacketInjection>,
    /// Encoded outbound injected D2GS packet frames waiting per peer.
    peer_injected_packets: BTreeMap<Peer, Vec<Vec<u8>>>,
    host_seat: Option<u32>,
}

impl LiveWorld {
    /// Create a world for the first character. `FORCED_SEED_SENTINEL` chooses a seed from the
    /// performance counter.
    #[cfg(test)]
    pub(crate) fn create(data_root: &DataRoot, first: &LivePlayer, forced_seed: u32) -> io::Result<Self> {
        Self::create_from(None, data_root, first, forced_seed)
    }

    /// Reuse tables matching the data root, expansion mode and difficulty, or load them now.
    pub(crate) fn create_from(data: Option<LiveData>, data_root: &DataRoot, first: &LivePlayer, forced_seed: u32) -> io::Result<Self> {
        Self::create_game(data, data_root, first.expansion, first.difficulty, first.ladder, forced_seed)
    }

    /// Initialize rooms, combat, loot and quests for the game settings before players join.
    pub fn create_game(data: Option<LiveData>, data_root: &DataRoot, expansion: bool, difficulty: u8, ladder: bool, forced_seed: u32) -> io::Result<Self> {
        // The act and its shared player, loot and NPC tables must come from the same source.
        let data = match data {
            Some(data) if data.fits(data_root, expansion) => data,
            _ => LiveData::load(data_root, expansion, difficulty)?,
        };
        let LiveData { data_root: loaded_root, calendar, tohit_factors, loot, hirelings, anim, arena, npc_tables, superuniques, .. } = data;
        let mut rng = GameRng::create(forced_seed, &mut HostClock);
        // Build Act I with the same map seed the client receives in 0x03.
        let (source, stage) = live_world_act::act_source(data_root, expansion, difficulty, 0, rng.map_seed())?;
        // Assume population inherits the game's random streams and current GUID counters.
        let counter = |unit_type| rng.guid_counter(unit_type) as i32;
        let start = PopulationStart {
            game_seed: rng.game().clone(),
            region_seed: rng.monster_seed(),
            control_draw: rng.object_seed(),
            // Population tracks monsters, objects and warp tiles. Placeholder gold uses the shared
            // item counter.
            guids: [counter(UnitType::Monster), counter(UnitType::Object), counter(UnitType::Tile)],
        };
        let mut world = World::new(
            &source,
            stage,
            start,
            LiveGame { difficulty, expansion, multiplayer: ladder },
        )?;
        // Population across acts, missiles, summons and loot consume one game stream in frame
        // order.
        world.population.game_seed = rng.share_game();
        // The map seed stays fixed as the game stream advances.
        world.population.set_init_seed_low(rng.map_seed());
        let (rules, classes) = world.roster_rules()?;
        let mut map = world.map.take().ok_or_else(|| io::Error::other("the world holds no collision map"))?;
        map.room_acts = vec![0; map.rooms.len()];
        let game = Game { application_membership: false, appended_clients: true, arena, ..Game::default() };
        let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);
        area.set_level_regions(world.level_regions());
        let (monstats_table, spawn_rows) = source.classes.spawn_tables()?;
        let component_counts = source.classes.component_counts()?;
        area.set_monstats(monstats_table, spawn_rows);
        d2_server_drlg::mods::set_mod_packet_tables(Some(std::sync::Arc::new(
            crate::mod_hooks::ServerModPacketTables::new(
                std::sync::Arc::clone(&loot),
                component_counts,
            ),
        )));
        area.st.ladder = ladder;
        area.st.resist_penalty = world.resist_penalty;
        area.st.combat.rules = Some((*world.combat).clone());
        area.st.combat.ordered_object_casts = !area.st.rules.native_d2r;
        area.set_hireling_tables(hirelings);
        if !superuniques.is_empty() {
            area.set_super_uniques(&superuniques);
        }
        area.st.combat.player_anim = Some(PlayerAnim(anim));
        // Use party membership order for the area's party lists.
        area.st.combat.party_order = Some(Vec::new());
        // The loot's item units draw the game stream (`adopt_game` with the shared GUIDs below).
        area.st.loot = Some(Loot::new(loot, forced_seed));
        area.st.combat.game_seed = rng.share_game();
        // Share one counter per unit type across population, summons, hirelings and loot.
        let guids = UnitGuids::starting_at(|unit_type| rng.guid_counter(unit_type));
        world.population.shared_guids = Some(guids.clone());
        area.st.combat.unit_guids = Some(guids.clone());
        if let Some(loot) = area.st.loot.as_mut() {
            loot.guids = Some(guids.clone());
            loot.rng.adopt_game(rng.share_game());
        }
        // Fork quest randomness from the game stream.
        let mut quests = Quests::new(rng.quest_control().low(), expansion, difficulty);
        quests.acts_loaded[0] = true;
        for (room, entry) in world.rooms.iter().enumerate() {
            quests.room_levels.insert(room as u32, entry.level);
            let near: Vec<u32> = world.near(room).iter().map(|&n| n as u32).collect();
            quests.adjacent_rooms.insert(room as u32, near);
        }
        area.set_quests(quests);
        let act0 = live_world_act::ActSlot {
            act: 0,
            world,
            room_base: 0,
            start: source.start.subtile,
            env: ActEnvironment::new(),
            env_active: false,
        };
        Ok(Self {
            acts: [Some(act0), None, None, None, None],
            client_acts: Vec::new(),
            waypoints: Vec::new(),
            portal_flags: Vec::new(),
            shared_guids: guids,
            area,
            game,
            rng,
            slots: Vec::new(),
            tohit_factors,
            death_saves: Vec::new(),
            disconnects: Vec::new(),
            departed: BTreeMap::new(),
            difficulty,
            terror: live_world_terror::Rotation::new(data_root, expansion, calendar)?,
            trade: live_trade::new_trade(),
            party: live_party::PartyControl::default(),
            npc: live_world_npc::NpcHost::new(Some(npc_tables)),
            data_root: loaded_root,
            joining: None,
            expansion,
            sync_warp: live_world_points::SyncWarpState::default(),
            save_file_requests: VecDeque::new(),
            leave_requested: false,
            act_builds: live_world_act::ActBuilds::default(),
            pending_travel: Vec::new(),
            clone_trigger: live_world_clone::CloneTrigger::default(),
            mod_outbox: Vec::new(),
            peer_mod_outbox: BTreeMap::new(),
            packet_injections: Vec::new(),
            peer_injected_packets: BTreeMap::new(),
            host_seat: None,
        })
    }

    /// Ladder status can change before admission. The source and mode determine the built world.
    pub fn built_for(&self, data_root: &DataRoot, expansion: bool, difficulty: u8) -> bool {
        &self.data_root == data_root && self.expansion == expansion && self.difficulty == difficulty
    }

    /// Apply the ladder setting before admission if the world predates the create request.
    pub fn set_ladder(&mut self, ladder: bool) {
        self.area.st.ladder = ladder;
        self.sync_multiplayer();
    }

    /// Keep monster level-scaling mode aligned with whether this is a closed non-ladder game.
    fn sync_multiplayer(&mut self) {
        let multiplayer = !self.area.st.closed_non_ladder();
        self.area.st.rules.multiplayer = multiplayer;
        for rules in &mut self.area.st.classes {
            rules.multiplayer = multiplayer;
        }
        for slot in self.acts.iter_mut().flatten() {
            slot.world.set_multiplayer(multiplayer);
        }
    }

    /// Run a quest callback between input and frame processing in host tests.
    #[cfg(feature = "test-support")]
    pub fn with_quest_fixture(&mut self, run: impl FnOnce(&mut crate::quest::Quests)) {
        self.area.with_quests_queued(&mut self.game, |quests, _| run(quests)).expect("live quests");
    }

    /// The game settings the world was built for: expansion, difficulty and ladder.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settings(&self) -> (bool, u8, bool) {
        (self.expansion, self.difficulty, self.area.st.ladder)
    }

    /// Enable quest-triggered save delivery and open/LAN host rules.
    pub fn set_open_host(&mut self, open: bool) {
        self.area.quests_mut().expect("live quest state").open_host = open;
        self.sync_multiplayer();
    }

    pub fn host_seat(&self) -> Option<u32> {
        self.host_seat
    }

    pub(super) fn bind_host_seat(&mut self, guid: u32) {
        if self.host_seat.is_none() {
            self.host_seat = Some(guid);
        }
    }

    pub(super) fn seated_host(&self) -> Option<u32> {
        let guid = self.host_seat?;
        let index = self.game.clients.iter().position(|client| client.guid == guid)?;
        self.slots.get(index)?.as_ref().map(|_| guid)
    }

    pub fn player_god_mode(&self, peer: Peer) -> bool {
        let Some(index) = self.index(peer) else { return false };
        self.area
            .st
            .units
            .iter()
            .find(|u| u.client == Some(index))
            .is_some_and(|u| u.god_mode)
    }

    /// Consume the next batch of saves on an open or LAN host.
    pub fn take_save_file_request(&mut self) -> Option<Vec<(Peer, LiveSave)>> {
        self.save_file_requests.pop_front()
    }

    /// Travel has run by this point. Only the outgoing copy needs the earlier quest word.
    fn queue_save_files(&mut self, baal_words: Option<&[(usize, u16)]>) {
        if !self.area.quests().is_some_and(|q| q.open_host) {
            return;
        }
        let mut saves = Vec::new();
        for client in 0..self.slots.len() {
            let Some(peer) = self.slots[client].as_ref().map(|slot| slot.peer) else { continue };
            let mut save = self.save_state(peer);
            if let Some(words) = baal_words {
                let Some(&(_, word)) = words.iter().find(|(id, _)| *id == client) else { continue };
                let Some((_, record)) = &mut save.quests else { continue };
                record[usize::from(crate::quest::real::EVE)] = word;
            }
            saves.push((peer, save));
        }
        self.save_file_requests.push_back(saves);
    }

    /// A quest leaves through the open Battle.net creator when present. Otherwise the
    /// newest remaining client is first on the game's client list.
    pub fn take_quest_leave(&mut self, creator: Option<crate::multi_peer::ConnectionId>) -> Option<Peer> {
        if !std::mem::take(&mut self.leave_requested) {
            return None;
        }
        if let Some(id) = creator
            && let Some(slot) = self.slots.iter().flatten().find(|slot| slot.peer.connection == id)
        {
            return Some(slot.peer);
        }
        self.slots.iter().rev().flatten().next().map(|slot| slot.peer)
    }

    /// Share the host's player GUID counter so corpses receive unique player IDs.
    pub fn set_player_guid_counter(&mut self, counter: Arc<std::sync::atomic::AtomicU32>) {
        self.area.set_player_guid_counter(counter);
    }

    /// The host can tick while the first player loads. Once admitted, the
    /// world advances its own clock in the frame loop.
    pub fn set_initial_frame(&mut self, frame: u32) {
        if self.game.clients.is_empty() {
            self.game.frame = frame;
        }
    }

    /// Allocate the hireling's seed and monster GUID after the joining player's creation and
    /// linking draws. The joining owner can receive direct messages but only players already
    /// placed in the game receive the pet assignment and any dismissal during loading.
    fn load_merc(&mut self, owner_guid: u32, player: &LivePlayer, client: &mut Client) -> Option<(MercLoad, u32, (u32, u32))> {
        let saved = player.hireling.as_ref()?;
        // Classic hirelings must match the client's act.
        let plan = self.area.plan_hireling(saved, player.act)?;
        let (merc_guid, seed) = self.create_monster_unit();
        let mut broadcast = |packet: &[u8]| {
            for (slot, other) in self.slots.iter().zip(&mut self.game.clients) {
                if slot.is_some() {
                    other.queue_packet(packet);
                }
            }
        };
        if plan.recast {
            let packet = pet_params_packet(
                PETTYPE_HIREABLE as u8,
                plan.class_id as u16,
                owner_guid,
                merc_guid,
                plan.seed,
                u32::from(plan.name_id),
            );
            broadcast(&packet);
            // The owner gets 0x81 with the pet list after its own 0x5B only for a living hireling.
        }
        if let Some(level) = plan.level {
            client.queue_packet(&crate::quest::npc_info(1, merc_guid, &[(3, LEVEL_MESSAGE)]));
            if plan.dead && plan.recast {
                client.queue_packet(&revive_cost_packet(plan.pet_name_id, revive_cost(level)));
                let dismissal = ServerMessage::PetUpdate(s2c::PetUpdate {
                    add: 0, pet_type: 0, monstats: 0, owner_id: 0, pet_id: merc_guid,
                }).encode();
                broadcast(&dismissal);
            }
        }
        Some((plan, merc_guid, seed))
    }

    /// Monsters created outside room population still draw from the game stream and share the
    /// monster GUID counter with population and summons.
    fn create_monster_unit(&mut self) -> (u32, (u32, u32)) {
        self.rng.set_guid_counter(UnitType::Monster, self.shared_guids.last(UnitType::Monster));
        let created = self.rng.create_unit(UnitType::Monster);
        self.shared_guids.set(UnitType::Monster, created.guid);
        for slot in self.acts.iter_mut().flatten() {
            slot.world.population.guids[0] = created.guid as i32;
        }
        let seed = created.seed.expect("a monster takes a unit seed");
        (created.guid, seed.words())
    }

    fn index(&self, peer: Peer) -> Option<usize> {
        self.slots.iter().position(|slot| slot.as_ref().is_some_and(|slot| slot.peer == peer))
    }

    /// Stage a player and commit the entry at once.
    pub fn admit(
        &mut self,
        peer: Peer,
        client: Client,
        player: &LivePlayer,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: QueueLoad<'_>,
    ) -> Result<(), AdmitError> {
        self.stage_admit(peer, client, player, bootstrap, priming_at, queue_load)?;
        Ok(self.commit_admit(peer)?)
    }

    /// Place a player whom nobody notices before [`Self::commit_admit`]; [`Self::turn_away`] takes them back.
    pub fn stage_admit(
        &mut self,
        peer: Peer,
        client: Client,
        player: &LivePlayer,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: QueueLoad<'_>,
    ) -> Result<(), AdmitError> {
        if self.index(peer).is_some() {
            return Err(io::Error::other("live world admitted a seat twice").into());
        }
        if let Some(native) = &player.native_items {
            native.preflight(&self.area, player, client.class).map_err(AdmitError::Rejected)?;
        }
        self.begin_joining(peer);
        let staged = self.place_joiner(peer, client, player, bootstrap, priming_at, queue_load);
        match &staged {
            Ok(()) => {}
            Err(AdmitError::Rejected(_)) => self.turn_away(peer),
            Err(AdmitError::Host(_)) => self.joining = None,
        }
        staged
    }

    /// Load the player with live item GUIDs and act data, then place the unit in the saved act's
    /// town.
    fn place_joiner(
        &mut self,
        peer: Peer,
        mut client: Client,
        player: &LivePlayer,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: QueueLoad<'_>,
    ) -> Result<(), AdmitError> {
        let index = self.game.clients.len();
        let guid = client.guid;
        // Create and link the player. The unit stays new through its first update frame.
        let created = self.rng.create_unit(UnitType::Player);
        client.new_unit = true;
        let mut link = self.rng.link_player(created.guid);
        // Restore both introduction bitsets before quest initialization. New characters run the
        // creation hook first. The regular join hook uses the same unit's seed and sends 0x5E, 0x28
        // and 0x29 after item skills and hireling packets.
        let joining = JoiningPlayer {
            client: index,
            guid,
            class: client.class,
            party: client.party_id,
            record: player.quest_record,
            spoken: player.spoken,
            intro2: player.intro2,
        };
        // Send the bootstrap through the skill table (0x94) before inventory, hireling and quest
        // packets.
        let load_prefix = bootstrap.iter().position(|message| message.encode().first() == Some(&0x94)).map_or(0, |at| at + 1);
        for message in &bootstrap[..load_prefix] {
            client.queue_packet(&message.encode());
        }
        // Restore items in the area so load packets use their live GUIDs.
        let loot = self.area.st.loot.as_mut().expect("the live area has items");
        // The host clock can advance before the area's first tick. Start saved
        // item timers on the frame that creates the player and their inventory.
        loot.current_frame = self.game.frame;
        // Set the owner's class before trading so a partner can see the correct grids before any
        // item moves.
        loot.inventory(index).class_id = Some(i32::from(client.class));
        loot.inventory(index).expansion = self.area.st.rules.expansion;
        let mut item_messages = Vec::new();
        let mut items_live = false;
        let mut restored = Vec::new();
        // A carried item too large for its item message: the client joins without its items
        // (the list stays as saved) and is disconnected after the join.
        let mut oversized_item = false;
        let wearer = (!player.created).then(|| join_wearer(&client, player));
        if let Some(native) = &player.native_items {
            item_messages = native.restore_worn(loot, index, player.gold, guid, wearer.as_ref()).map_err(AdmitError::Rejected)?;
            client.refresh_inventory = !loot.inventory(index).items.is_empty();
            items_live = true;
        } else if let Some((records, saved_list)) = &player.items {
            let reported = loot.unported.len();
            restored = loot.restore_loaded(index, records, player.gold, guid);
            if player.created {
                loot.keep_created_flags(index);
            }
            let verified = loot.unported.len() == reported
                && loot.prepare_restored_player(index, &mut restored, records, saved_list, self.area.st.ladder, wearer.as_ref());
            let messages = loot.updated_item_messages(index, guid);
            // A rejoin can precede the frame that removes the owner's old bodies.
            loot.finish_item_updates();
            if verified && loot.unported.len() == reported {
                item_messages = messages;
                items_live = true;
            } else {
                eprintln!("live world: item list kept as saved: {} records, {:?}", records.len(), loot.unported);
                oversized_item = loot.unported[reported..].iter().any(|&(_, note)| note == crate::item::serialize::OVERSIZED_ITEM);
                let cleared = {
                    let inventory = loot.inventory(index);
                    let cleared = std::mem::take(&mut inventory.items);
                    // The item skills of the records go with them.
                    inventory.direct.clear();
                    inventory.skills = crate::item::stack::DEFAULT_ITEM_SKILLS.to_vec();
                    cleared
                };
                for item in &cleared {
                    loot.cancel_item_replenish(item);
                }
            }
        } else {
            loot.inventory(index).gold = player.gold;
            loot.inventory(index).gold_synced = player.gold;
        }
        // The saved arm items are already in the active slots. Restore the set flag without
        // moving them, and resolve both sets against the newly assigned item IDs.
        if let Some(hands) = player.hands {
            let inventory = loot.inventory(index);
            let guids: Vec<_> = live_world_cmds::carried_guids(&inventory.items).collect();
            inventory.hands = hands.resolve(&guids);
        }
        if items_live {
            restore_join_equipment(&mut client, player, loot, index, &restored);
            for packet in std::mem::take(&mut loot.inventory(index).direct) {
                client.queue_packet(&packet);
            }
        }
        // Restore the body after inventory and announce it to players already in the game.
        let (body, corpse_live) = if let Some(native) = &player.native_items {
            let body = if native.has_corpse() {
                let body = self.area.loaded_body_guid(guid);
                let _ = self.rng.link_player(body);
                let loot = self.area.st.loot.as_mut().expect("the live area has items");
                let direct = native.restore_corpse(loot, index, body).map_err(AdmitError::Rejected)?;
                self.announce_loaded_body(guid, body, &mut client, direct);
                Some(body)
            } else {
                None
            };
            (body, true)
        } else {
            self.load_corpse(index, guid, player, items_live, &mut client)
        };
        // Create the hireling and send its load packets after the player's inventory.
        let hireling = self.load_merc(guid, player, &mut client);
        self.staged().hireling = hireling.as_ref().map(|&(_, merc_guid, _)| merc_guid);
        // In expansion games restore hireling equipment before the golem. The owner sees it in the
        // first hireling update.
        if self.area.st.rules.expansion
            && let Some((_, merc_guid, _)) = &hireling
        {
            let loot = self.area.st.loot.as_mut().expect("the live area has items");
            if let Some(native) = &player.native_items {
                native.restore_merc(loot, index, *merc_guid).map_err(AdmitError::Rejected)?;
            } else if !player.hireling_items.is_empty() {
                loot.restore_hireling_items(index, *merc_guid, &player.hireling_items, Some(self.area.st.ladder));
            }
        }
        let loot = self.area.st.loot.as_mut().expect("the live area has items");
        // Retain the Iron Golem item GUID for placement. Only classic loads may discard a bad record.
        let golem = if let Some(native) = &player.native_items {
            native.restore_golem(loot).map_err(AdmitError::Rejected)?
        } else {
            player.golem.as_ref().filter(|_| player.expansion).and_then(|record| {
                let guid = loot.restore_golem_item(record, (0, 0), Some(self.area.st.ladder));
                if guid.is_none() {
                    eprintln!("live world: golem item not restored: {:?}", loot.unported);
                }
                guid
            })
        };
        self.staged().golem = golem;
        let loot = self.area.st.loot.as_mut().expect("the live area has items");
        let selection = |(hand, data): (u8, crate::item::skill_select::Hand)| {
            ServerMessage::SetSkill(s2c::SetSkill { unit_type: 0, unit_id: guid, hand, skill: data.skill as u16, owner_id: data.owner })
        };
        let inventory = loot.inventories.iter().find(|inv| inv.client == index).expect("joining inventory");
        // Restore only owned, non-default selections before control. The later player-data
        // replay includes both saved rows even when the skill lookup failed.
        if !player.created && player.hands.is_some() {
            let active = crate::item::skill_select::saved_selections(&loot.data, inventory, i32::from(client.class), &player.skills);
            for message in active.map(selection) {
                client.queue_packet(&message.encode());
            }
        }
        // The saved set switch finishes hand restoration before the quest join callback.
        // Consume it here so the later owner handshake cannot send it a second time.
        let load_prefix = if let Some(switch @ ServerMessage::WeaponSwitch(_)) = bootstrap.get(load_prefix) {
            client.queue_packet(&switch.encode());
            load_prefix + 1
        } else {
            load_prefix
        };
        // Consult only the roots left on the player after placement and save validation.
        let quest_items = if items_live && !player.created {
            restored_quest_items(&loot.data.tables, inventory, self.difficulty)
        } else {
            Vec::new()
        };
        if let Some(joined) = self.area.quests_mut().map(|quests| {
            if player.created {
                created_player_join_game(quests, joining, &mut link)
            } else {
                player_join_game_with_waypoints(quests, joining, quest_items, &mut link, |level| {
                    self.acts.iter().flatten().find_map(|slot| slot.world.waypoint_id(level))
                        .is_none_or(|id| crate::world::object_ops::check_waypoint(&player.waypoints, id))
                })
            }
        }) {
            for (to, packet) in joined.packets {
                if to == index {
                    client.queue_packet(&packet);
                } else if let Some(other) = self.game.clients.get_mut(to) {
                    other.queue_packet(&packet);
                }
            }
            self.staged().requests = joined.requests;
        }

        // Resolve hotkey item GUIDs against the restored inventory.
        let (live_hotkeys, hotkeys) = if let Some((image, skill_count)) = player.hotkeys {
            let loot = self.area.st.loot.as_mut().expect("the live area has items");
            let items = items_live.then_some(loot.inventory(index).items.as_slice());
            let keys = if player.native_items.is_some() {
                super::hotkeys::Hotkeys::from_native_image(&image)
            } else {
                super::hotkeys::Hotkeys::from_image(&image)
            };
            let live = live_world_cmds::LiveHotkeys::from_hotkeys(&keys, items);
            let messages = items.map(|items| {
                keys.bootstrap_messages_with(skill_count, |at| Some(live_world_cmds::hotkey_item_guid(items, at)))
                    .collect::<Vec<_>>()
            });
            (live, messages)
        } else {
            (live_world_cmds::LiveHotkeys::default(), None)
        };
        let join_act = self.join_act_for(player.act);
        if self.acts[usize::from(join_act)].is_none() {
            self.staged().installed_act = Some(join_act);
        }
        self.ensure_act(join_act)?;
        // Draw one town spawn in the joining act only.
        let (global_room, join_start) = self.join_spawn(join_act)?;
        let local_room = self.act_slot(join_act).world.local_room(global_room).expect("join room in join act");
        let (mut bootstrap, mut priming_at) = self.rewrite_bootstrap(join_act, bootstrap, priming_at, item_messages, hotkeys);
        // After hotkeys always send 0x23 for the left skill (slot 1) and right skill (slot 0)
        // before priming changed stats. Only plain bootstrap profiles already include the pair.
        let after_hotkeys = bootstrap.iter().rposition(|m| matches!(m, ServerMessage::SkillHotkey(_))).map_or(0, |at| at + 1);
        if !bootstrap[after_hotkeys..].iter().any(|m| matches!(m, ServerMessage::SetSkill(_))) {
            let hands = self.area.st.loot.as_mut().expect("the live area has items").inventory(index).hands.clone();
            let at = priming_at.unwrap_or(bootstrap.len()).min(bootstrap.len()).max(after_hotkeys.min(bootstrap.len()));
            let pair = [(1u8, hands.left_data), (0u8, hands.right_data)].map(selection);
            bootstrap.splice(at..at, pair);
            priming_at = priming_at.map(|p| if p >= at { p + 2 } else { p });
        }
        // The four owner updates follow priming and precede the act load. Attach the
        // corresponding list when the player unit becomes available.
        client.other_scroll_bonus = player.client.other_scroll_bonus;
        let bonus = resistance_scroll::on_join(self.area.st.rules.expansion, client.other_scroll_bonus, &player.quest_record);
        let scroll_list = (bonus != 0).then(|| {
            let (list, updates) = resistance_scroll::grant(guid, bonus);
            let at = priming_at.unwrap_or_else(|| {
                bootstrap.iter().position(|m| matches!(m, ServerMessage::LoadAct(_))).unwrap_or(bootstrap.len())
            }).min(bootstrap.len());
            priming_at = Some(at);
            bootstrap.splice(at..at, updates);
            list
        });
        // The skill table and any saved set switch have already gone out.
        debug_assert!(bootstrap.len() >= load_prefix);
        let (load_rest, rest_priming_at) = (&bootstrap[load_prefix.min(bootstrap.len())..], priming_at.map(|at| at.saturating_sub(load_prefix)));

        client.client_no = index as i32 + 1;
        client.act = Some(join_act);
        client.level_act = Some(join_act);
        client.near_rooms_active = false;
        if let Some(unit) = client.unit.as_mut() {
            unit.position = (0, 0);
        }
        // Prime vitals before placing the unit.
        queue_load(&mut client, load_rest, rest_priming_at).map_err(AdmitError::Rejected)?;
        if let Some(unit) = client.unit.as_mut() {
            unit.position = (join_start[0] as u32, join_start[1] as u32);
        }
        client.room = None;
        client.adjacent_rooms = Vec::new();
        // Mana regeneration needs the class's ManaRegen divisor, which the unplaced client lacks.
        if let Some(unit) = client.unit.as_mut()
            && unit.charstats_mana_regen.is_none()
        {
            let class = usize::from(client.class);
            unit.charstats_mana_regen = self.npc.tables.as_ref().and_then(|tables| tables.char_stats.get(class)).map(|row| row.mana_regen);
        }
        self.game.clients.push(client);
        self.client_acts.push(join_act);
        self.waypoints.push(player.waypoints);
        // Every player starts with the Rogue Encampment flag (0x5F). Placement adds the spawn
        // level, so later-act joins retain both towns.
        let init_portal = {
            let slot = self.act_slot(join_act);
            slot.world.portal_flag(TOWN_LEVELS[0]) | slot.world.portal_flag(slot.world.town_level)
        };
        self.portal_flags.push(init_portal);
        for slot in self.acts.iter_mut().flatten() {
            slot.world.add_players(index + 1);
            slot.world.set_waypoints(index, player.waypoints);
            if let Some(entry) = slot.world.portal_flags.get_mut(index) {
                *entry |= init_portal;
            }
        }
        let [x, y] = join_start.map(|v| v as u16);
        let mut path = DynamicPath::new_player(x, y, Some(global_room), PLAYER_SIZE);
        path.room = Some(global_room);
        self.slots.push(Some(Slot {
            peer,
            pending_sale: None,
            terminal_save_taken: false,
            walker: Walker {
                path,
                moving: None,
                motion_link: 0,
                target: None,
                entity_target: None,
                warp_target: None,
                do_update: false,
                room_link: crate::unit_guids::next_room_link(),
                strength: player.strength,
                dexterity: player.dexterity,
            },
            items_live,
            native_items: player.native_items.is_some(),
            stash_source: None,
            corpse_live,
            hotkeys: live_hotkeys,
            cutscene_pending: false,
            skills_dirty: false,
            progression: 0,
            died: false,
            coordinate_movement: Default::default(),
        }));
        self.admit_trade(index);
        // Send the spawn room's tile rectangle (0x07) before assigning the room. Revealing adjacent
        // rooms sends the spawn room again.
        {
            let room = self.act_slot(join_act).world.rooms[local_room];
            let reveal = ServerMessage::RoomAdd(s2c::RoomAdd { x: room.origin[0] as u16, y: room.origin[1] as u16, area: room.level as u8 });
            self.game.clients[index].queue_packet(&reveal.encode());
        }
        // Establish the client's first room membership.
        let players = players(&self.slots, &self.game, &self.area, &self.act_slot(join_act).world);
        {
            let join_world = &mut self.acts[usize::from(join_act)].as_mut().expect("join act loaded").world;
            transition::on_client_room_change(join_world, Some(&mut self.area), &mut self.game, &players, index, local_room)?;
            join_world.push_rooms(&mut self.area);
        }
        live_world_act::sync_portal_flags_from_act(&mut self.acts, &mut self.portal_flags, index, join_act);
        let adjacent = self.game.clients[index].adjacent_rooms.clone();
        frame::place_player(&mut self.game, index, global_room as u32, adjacent);
        // Place the unit before sending the joiner's 0x15 and 0x7E.
        for packet in join_placement_packets(guid, x, y) {
            self.game.clients[index].queue_packet(&packet);
        }
        self.game.clients[index].connection_state = STATE_JOINING;
        let level = self.act_slot(join_act).world.rooms[local_room].level;
        if let Some(quests) = self.area.quests_mut()
            && let Some(player) = quests.player_by_client(index)
        {
            quests.players[player].level = Some(level);
            quests.players[player].room = Some(global_room as u32);
            quests.players[player].client_act = crate::quest::act_of_level(level);
        }
        let class = usize::from(self.game.clients[index].class);
        let spec = PlayerSpec {
            client: index,
            strength: player.strength,
            dexterity: player.dexterity,
            armor_class: player.armor_class,
            tohit: 0,
            tohit_factor: self.tohit_factors.get(class).copied().unwrap_or(0),
            seed: link.words(),
            vitality: player.vitality,
            energy: player.energy,
            stats: &[],
        };
        let prev_act = self.area.st.map.active_act;
        self.area.st.map.active_act = Some(join_act);
        // The first party and pet poll is relative to placement, even when
        // the area has not run its first frame yet.
        self.area.st.frame = self.game.frame;
        let unit = self.area.add_player(&self.game, &spec, &[]);
        // Queue the new player's alignment change before populating the room. Updates run newest
        // first, so newly spawned units appear before the player's 0xA8.
        frame::link_unit(&mut self.game, index);
        // Restore the ranks advertised in 0x94 so the player can select those skills with 0x3C.
        for message in &bootstrap {
            if let ServerMessage::BaseSkillLevels(list) = message {
                for skill in list.skills.iter().filter(|skill| skill.level > 0) {
                    self.area.st.combat.set_player_skill(unit, i32::from(skill.skill), i32::from(skill.level));
                }
            }
        }
        self.area.set_learned_skills(index, &player.skills);
        let rechecked = sync_loaded_equipment(&mut self.area.st, unit, index);
        self.area.with_game_ctx(Some(&mut self.game), |ctx| ctx.sync_item_auras(unit, &BTreeMap::new()));
        // Initialize unarmed combat stats, then sync equipped and carried weapons for damage,
        // throws and stack reloads.
        if let Some(anim) = self.area.st.combat.player_anim.clone() {
            let class = i32::from(self.game.clients[index].class);
            self.area.st.combat.arms.insert(unit, arms(&anim.0, class, None, None));
            sync_arms(&mut self.area.st, unit);
        }
        if player.hands.is_some() {
            self.area.restore_hand_skills(unit, index);
        }
        if let Some(vitals) = self.game.clients[index].unit.as_mut() {
            let u = &mut self.area.st.units[unit as usize];
            let base = |id: u32| u.base_stats().get(&id).copied().unwrap_or(0);
            let (max_life, max_mana, max_stamina) = (u.stat(STAT_MAXHP), u.stat(STAT_MAXMANA), u.stat(STAT_MAXSTAMINA));
            u.synced_max_bonus = [
                max_life.wrapping_sub(base(STAT_MAXHP)),
                max_mana.wrapping_sub(base(STAT_MAXMANA)),
                max_stamina.wrapping_sub(base(STAT_MAXSTAMINA)),
            ];
            vitals.max_life = max_life;
            vitals.max_mana = max_mana;
            vitals.max_stamina = max_stamina;
            if rechecked {
                super::native_load::restore_resources(vitals, max_life, max_mana);
                u.set(STAT_HITPOINTS, vitals.hitpoints);
                u.set(STAT_MANA, vitals.mana);
            }
            // Players start at maximum stamina regardless of the saved value.
            vitals.stamina = max_stamina;
            u.set(live_world_cmds::STAT_STAMINA, max_stamina);
        }
        // Place the saved corpse in town before the hireling.
        if let Some(body) = body {
            self.place_loaded_corpse(unit, join_act, guid, body)?;
            self.area.mark_body_placement(body, &self.game);
        }
        // Move the hireling to its owner if its pet type allows warping.
        if let Some((plan, merc_guid, seed)) = hireling {
            let queued = self.area.st.combat.direct.len();
            let placed = self.area.place_loaded_hireling(index, &plan, merc_guid, seed, (join_start[0], join_start[1]), global_room as u32);
            for (to, packet) in self.area.st.combat.direct.split_off(queued) {
                if let Some(other) = self.game.clients.get_mut(to) {
                    other.queue_packet(&packet);
                }
            }
            // A living hireling enters from no room. Assign it now so the next room
            // update sends the warp without rearming the placement think timer.
            if let Some(unit) = placed && plan.recast && !plan.dead {
                self.area.update_monster_visibility(&mut self.game, unit, None);
            }
        }
        // After placing the hireling, attempt to summon the Iron Golem and clear its item GUID even
        // if the cast fails.
        if let Some(item) = golem {
            let queued = self.area.st.combat.direct.len();
            match self.area.respawn_iron_golem(&self.game, index, item) {
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => {
                    eprintln!("live world: the saved Iron Golem was not summoned: {:?}", self.area.st.combat.merc.log);
                    self.area.st.loot.as_mut().expect("the live area has items").discard_unplaced_item(item);
                }
            }
            for (to, packet) in self.area.st.combat.direct.split_off(queued) {
                if let Some(other) = self.game.clients.get_mut(to) {
                    other.queue_packet(&packet);
                }
            }
        }
        if self.area.st.rules.native_d2r
            && self.game.clients[index].class == 7
            && let Some(saved_demon) = player.native_items.as_ref().and_then(|native| native.demon.as_ref())
            && self.area.can_respawn_bound_demon(saved_demon).is_some()
        {
            let (demon_guid, seed) = self.create_monster_unit();
            let queued = self.area.st.combat.direct.len();
            let _ = self.area.respawn_bound_demon(index, saved_demon, demon_guid, seed, (join_start[0], join_start[1]), global_room as u32);
            for (to, packet) in self.area.st.combat.direct.split_off(queued) {
                if let Some(other) = self.game.clients.get_mut(to) {
                    other.queue_packet(&packet);
                }
            }
        }
        self.area.st.map.active_act = prev_act;
        if let Some(native) = &player.native_items
            && !native.pets_restored(&self.area, index)
        {
            // Pet creation needs a placed owner.
            return Err(AdmitError::Rejected(io::Error::new(io::ErrorKind::InvalidData, "native pet placement failed")));
        }
        // Restore unspent points before adding quest and level rewards.
        if let Some(unit) = self.area.st.units.iter_mut().find(|unit| unit.client == Some(index)) {
            unit.set(STAT_STATPTS, player.stat_points);
            unit.set(STAT_NEWSKILLS, player.new_skills);
            unit.set(STAT_GOLDBANK, player.gold_bank);
            for &(id, value) in &player.saved_stats {
                unit.set(id, value);
            }
            if let Some(list) = scroll_list {
                unit.states.attach(list);
            }
        }
        let joining = self.staged();
        joining.enters = (level, join_act);
        joining.oversized_item = oversized_item;
        joining.stash_source = player.native_items.as_ref().and_then(|items| items.stash_source.clone());
        Ok(())
    }

    /// The load's item messages come from the area (their GUIDs are the area's), and the act
    /// pair follows the priming when the load has none.
    fn rewrite_bootstrap(
        &self,
        join_act: u8,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        items: Vec<ServerMessage>,
        hotkeys: Option<Vec<ServerMessage>>,
    ) -> (Vec<ServerMessage>, Option<usize>) {
        // The hotkey rows with their item GUIDs replace the load's item-less rows in place.
        let replaced;
        let mut priming_at = priming_at;
        let bootstrap = match hotkeys {
            Some(hotkeys) => {
                let is_hotkey = |message: &ServerMessage| matches!(message, ServerMessage::SkillHotkey(_));
                let original = bootstrap.iter().position(is_hotkey).or_else(|| bootstrap.iter().position(|m| matches!(m, ServerMessage::SetSkill(_))));
                // With only item-bound hotkeys the unplaced load has no rows to replace.
                // Insert them before priming so the following hand pair also precedes vitals.
                let original = original.or(priming_at).unwrap_or(bootstrap.len()).min(bootstrap.len());
                let removed_before = |end: usize| bootstrap[..end.min(bootstrap.len())].iter().filter(|m| is_hotkey(m)).count();
                let mut rows: Vec<ServerMessage> = bootstrap.iter().filter(|m| !is_hotkey(m)).cloned().collect();
                let at = original - removed_before(original);
                let inserted = hotkeys.len();
                rows.splice(at..at, hotkeys);
                priming_at = priming_at.map(|p| {
                    let shifted = p - removed_before(p);
                    if p >= original { shifted + inserted } else { shifted }
                });
                replaced = rows;
                &replaced[..]
            }
            None => bootstrap,
        };
        let is_item = |message: &ServerMessage| matches!(message, ServerMessage::ItemWorld(_) | ServerMessage::ItemOwned(_));
        let first_item = bootstrap.iter().position(is_item);
        // Without saved item messages, send updated items before hotkeys.
        let insert_at = first_item.or_else(|| bootstrap.iter().position(|message| matches!(message, ServerMessage::SkillHotkey(_))));
        let mut out = Vec::with_capacity(bootstrap.len() + items.len() + 2);
        let mut new_priming = None;
        let mut items = Some(items);
        for (index, message) in bootstrap.iter().enumerate() {
            if Some(index) == priming_at {
                new_priming = Some(out.len());
            }
            if Some(index) == insert_at {
                out.extend(items.take().unwrap_or_default());
            }
            if !is_item(message) {
                out.push(message.clone());
            }
        }
        if priming_at.is_some_and(|at| at >= bootstrap.len()) {
            new_priming = Some(out.len());
        }
        if let Some(items) = items.take().filter(|items| !items.is_empty()) {
            let at = new_priming.unwrap_or(out.len());
            let count = items.len();
            out.splice(at..at, items);
            new_priming = new_priming.map(|priming| priming + count);
        }
        let town_level = self.act_slot(join_act).world.town_level;
        // Send the act's current cycle, ticks and eclipse in 0x53 even when joining mid-game.
        let time = self.act_slot(join_act).env.time_of_day();
        let timer = s2c::ActTimer { index: time.cycle_index, ticks: time.ticks, eclipse: u8::from(time.eclipse) };
        let mut has_load_act = false;
        for message in &mut out {
            match message {
                ServerMessage::LoadAct(load) => {
                    load.act = join_act;
                    load.town_area = town_level as u16;
                    load.game_seed = self.rng.map_seed();
                    load.object_seed = self.rng.object_seed();
                    has_load_act = true;
                }
                ServerMessage::ActTimer(act_timer) => *act_timer = timer.clone(),
                _ => {}
            }
        }
        if !has_load_act {
            // The low seed word drives the map and the high word drives objects.
            out.push(ServerMessage::LoadAct(s2c::LoadAct {
                act: join_act,
                town_area: town_level as u16,
                game_seed: self.rng.map_seed(),
                object_seed: self.rng.object_seed(),
            }));
            out.push(ServerMessage::ActTimer(timer));
        }
        (out, new_priming.or(priming_at))
    }

    /// Return the active difficulty scaling mode (`None` = Auto, `Some(1..=8)` = Custom)
    /// and the effective player count (`1..=8`).
    pub fn difficulty_scaling(&self) -> (Option<u8>, u8) {
        let custom = self.area.st.custom_players;
        let effective = custom.unwrap_or_else(|| self.slots.iter().flatten().count().clamp(1, 8) as u8);
        (custom, effective)
    }

    /// Update monster difficulty scaling (`None` = Auto, `Some(1..=8)` = Custom), broadcast
    /// `0xE8` to native clients, and optionally broadcast a server chat notice to all clients.
    pub fn set_difficulty_scaling(&mut self, custom: Option<u8>, announce_chat: bool) {
        let custom = custom.map(|n| n.clamp(1, 8));
        self.area.st.custom_players = custom;
        let (_, effective) = self.difficulty_scaling();
        self.broadcast_difficulty_scaling_event(None, custom, effective);
        if announce_chat {
            let notice = match custom {
                Some(n) => format!("Players set to {n}."),
                None => format!("Players set to auto (currently {effective})."),
            };
            self.send_system_chat(None, notice.as_bytes());
        }
    }

    fn broadcast_difficulty_scaling_event(&mut self, recipient: Option<usize>, custom: Option<u8>, effective: u8) {
        if !self.area.st.rules.native_d2r {
            return;
        }
        let Ok(bytes) = d2_gs::d2r::Event::DifficultyScaling { custom, effective_players: effective }.encode() else {
            return;
        };
        match recipient {
            Some(index) => {
                if self.slots.get(index).and_then(|s| s.as_ref()).is_some_and(|s| s.native_items)
                    && let Some(client) = self.game.clients.get_mut(index)
                {
                    client.queue_packet(&bytes);
                }
            }
            None => {
                for (index, slot) in self.slots.iter().enumerate() {
                    if slot.as_ref().is_some_and(|s| s.native_items)
                        && let Some(client) = self.game.clients.get_mut(index)
                        && client.connection_state == STATE_IN_GAME
                    {
                        client.queue_packet(&bytes);
                    }
                }
            }
        }
    }

    fn notify_difficulty_scaling_on_join(&mut self, joining: usize) {
        let (custom, effective) = self.difficulty_scaling();
        // Always sync the joining native client; in Auto mode also update already-in-game native clients.
        self.broadcast_difficulty_scaling_event(Some(joining), custom, effective);
        if custom.is_none() && self.area.st.rules.native_d2r {
            if let Ok(bytes) = (d2_gs::d2r::Event::DifficultyScaling { custom, effective_players: effective }).encode() {
                for (index, slot) in self.slots.iter().enumerate() {
                    if index != joining
                        && slot.as_ref().is_some_and(|s| s.native_items)
                        && let Some(client) = self.game.clients.get_mut(index)
                        && client.connection_state == STATE_IN_GAME
                    {
                        client.queue_packet(&bytes);
                    }
                }
            }
        }
        // Inform joining players (especially 1.14d clients) when custom difficulty scaling is active.
        if let Some(n) = custom {
            let notice = format!("Players set to {n}.");
            self.send_system_chat(Some(joining), notice.as_bytes());
        }
    }

    fn notify_difficulty_scaling_on_leave(&mut self) {
        let (custom, effective) = self.difficulty_scaling();
        if custom.is_none() {
            self.broadcast_difficulty_scaling_event(None, custom, effective);
        }
    }

    /// Route an inbound C2S `0xEC` mod-channel message from `peer` to the active server mod
    /// assigned `channel_id`, collecting any outbound replies/broadcasts and packet injections.
    pub fn handle_mod_message(&mut self, peer: Peer, channel_id: u16, payload: &[u8]) {
        let Some(index) = self.index(peer) else {
            return;
        };
        if self.disconnects.iter().any(|&(pending, _)| pending == peer)
            || self.game.clients[index].connection_state != STATE_IN_GAME
        {
            return;
        }
        let sender_id = self.game.clients[index].guid;
        let allow = self.can_command_world(index);
        let mut outbox = std::mem::take(&mut self.mod_outbox);
        let mut injections = std::mem::take(&mut self.packet_injections);
        let result = self.area.with_live_world_bridge(|bridge| {
            crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(bridge), || {
                if allow {
                    crate::mods::dispatch_host_message(sender_id, channel_id, payload)
                } else {
                    crate::mods::dispatch_mod_net_message(sender_id, channel_id, payload)
                        .map(|_| None)
                }
            })
        });
        self.mod_outbox = outbox;
        self.packet_injections = injections;
        // The area now owns the collision map again. Game operations may emit mod hooks.
        let result = result.and_then(|pending| {
            if let Some(command) = pending {
                let response = self.world_command(index, peer, &command.bytes);
                crate::mods::with_mod_frame_io(
                    &mut self.mod_outbox,
                    &mut self.packet_injections,
                    None,
                    || command.reply(&response),
                )?;
            }
            Ok(())
        });
        if let Err(error) = result {
            eprintln!("live world: mod message error on channel {channel_id}: {error}");
        }
        self.flush_mod_outbox();
    }

    /// Return the live unit GUID of `peer`, or its seat identity if not yet loaded.
    pub fn peer_unit_id(&self, peer: Peer) -> u32 {
        self.index(peer)
            .map_or(u32::from(peer.identity.0), |index| self.game.clients[index].guid)
    }

    /// On-demand snapshot of all live monsters and corpses in this world.
    pub fn query_monsters_and_corpses(&self) -> Vec<d2_mod::WorldUnitSnapshot> {
        self.area.query_monsters_and_corpses()
    }

    /// Set or clear the authoritative `airborne` flag on dead monster corpse `unit_id`.
    pub fn set_corpse_airborne(&mut self, unit_id: u32, airborne: bool) -> bool {
        self.area.set_corpse_airborne(unit_id, airborne)
    }

    /// Land dead monster corpse `unit_id` on the nearest walkable tile to `(target_x, target_y)`.
    pub fn land_corpse(&mut self, unit_id: u32, target_x: i32, target_y: i32) -> Option<(i32, i32)> {
        self.area.land_corpse(unit_id, target_x, target_y)
    }

    /// Fan out queued `OutboundModMessage`s and `OutboundPacketInjection`s into per-peer queues.
    fn flush_mod_outbox(&mut self) {
        if !self.mod_outbox.is_empty() {
            let pending = std::mem::take(&mut self.mod_outbox);
            for msg in pending {
                let Ok(encoded) = d2_gs::d2r::encode_mod_message(msg.channel_id, &msg.payload)
                else {
                    continue;
                };
                match msg.target {
                    d2_mod::ModNetTarget::Player(unit_id) => {
                        for (index, slot) in self.slots.iter().enumerate() {
                            if let Some(slot) = slot
                                && slot.native_items
                                && self.game.clients[index].connection_state == STATE_IN_GAME
                                && self.game.clients[index].guid == unit_id
                            {
                                self.peer_mod_outbox
                                    .entry(slot.peer)
                                    .or_default()
                                    .push(encoded.clone());
                                break;
                            }
                        }
                    }
                    d2_mod::ModNetTarget::Broadcast => {
                        for (index, slot) in self.slots.iter().enumerate() {
                            if let Some(slot) = slot
                                && slot.native_items
                                && self.game.clients[index].connection_state == STATE_IN_GAME
                            {
                                self.peer_mod_outbox
                                    .entry(slot.peer)
                                    .or_default()
                                    .push(encoded.clone());
                            }
                        }
                    }
                    d2_mod::ModNetTarget::Server => {}
                }
            }
        }
        if !self.packet_injections.is_empty() {
            let pending = std::mem::take(&mut self.packet_injections);
            for inj in pending {
                let Some(encoded) = d2_server_drlg::mods::encode_s2c_injection_bytes(&inj.packet_bin)
                else {
                    continue;
                };
                match inj.target {
                    d2_mod::ModNetTarget::Player(unit_id) => {
                        for (index, slot) in self.slots.iter().enumerate() {
                            if let Some(slot) = slot
                                && self.game.clients[index].connection_state == STATE_IN_GAME
                                && self.game.clients[index].guid == unit_id
                            {
                                self.peer_injected_packets
                                    .entry(slot.peer)
                                    .or_default()
                                    .push(encoded.clone());
                                break;
                            }
                        }
                    }
                    d2_mod::ModNetTarget::Broadcast => {
                        for (index, slot) in self.slots.iter().enumerate() {
                            if let Some(slot) = slot
                                && self.game.clients[index].connection_state == STATE_IN_GAME
                            {
                                self.peer_injected_packets
                                    .entry(slot.peer)
                                    .or_default()
                                    .push(encoded.clone());
                            }
                        }
                    }
                    d2_mod::ModNetTarget::Server => {}
                }
            }
        }
    }

    /// Drain outbound encoded `0xEC` mod-channel frames queued for `peer`.
    pub fn take_mod_messages(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.flush_mod_outbox();
        self.peer_mod_outbox.remove(&peer).unwrap_or_default()
    }

    /// Drain outbound encoded D2GS packets injected for `peer` via `send_packet`.
    pub fn take_injected_packets(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.flush_mod_outbox();
        self.peer_injected_packets.remove(&peer).unwrap_or_default()
    }

    /// Server disconnects announce the account before cleanup. Dropped connections send event 0
    /// without an account before cleanup. Voluntary leaves announce the account afterward.
    pub fn depart(&mut self, peer: Peer, departure: LiveDeparture) {
        let Some(index) = self.index(peer) else { return };
        let client = &self.game.clients[index];
        let event = |message_type, account: &[u8]| EventMessage {
            message_type,
            ..EventMessage::player_joined(&client.char_name, account)
        };
        let (before, after) = match departure {
            LiveDeparture::Left => (None, Some(event(EVENT_LEFT, &client.account))),
            LiveDeparture::Quest => (None, None),
            LiveDeparture::Disconnected(message_type) => (Some(event(message_type, &client.account)), None),
            LiveDeparture::Dropped => (Some(event(DISCONNECT_TIMED_OUT, &[])), None),
        };
        if let Some(event) = before
            && let Err(error) = frame::broadcast_event_message(&mut self.game, &event)
        {
            eprintln!("live world: departure event failed: {error:?}");
        }
        self.remove(peer);
        if let Some(event) = after
            && let Err(error) = frame::broadcast_event_message(&mut self.game, &event)
        {
            eprintln!("live world: departure event failed: {error:?}");
        }
    }

    /// Send 0x5C to remaining players and leave the unit removal for the next room update.
    pub fn remove(&mut self, peer: Peer) {
        let Some(index) = self.index(peer) else { return };
        let leave_area = self
            .game
            .clients
            .get(index)
            .and_then(|c| c.room)
            .and_then(|r| self.room_level(r as usize))
            .unwrap_or_else(|| self.act_slot(self.client_acts[index]).world.town_level);
        crate::mod_hooks::dispatch_world_leave(leave_area as u32);
        // A departure drops the client's travel that waits for its act's build.
        self.drop_travel(index);
        let save = self.save_state(peer);
        // Announce departure after removing the client from the game list and before cleaning up
        // its interactions.
        frame::broadcast_player_leave(&mut self.game, index);
        // Remove party membership before the quest callbacks.
        let levels = self.player_levels();
        live_party::remove_unit_from_party(&mut self.game, &mut self.party, &levels, index);
        self.set_party_order();
        if let Some(quests) = self.area.quests_mut() {
            for p in &mut quests.players {
                if !p.left
                    && let Some(c) = self.game.clients.get(p.client)
                {
                    p.party = c.party_id;
                }
            }
        }
        self.area.free_departing_pets(&mut self.game, index);
        self.area.clear_warlock_owner(&mut self.game, index);
        // Remove the client's NPC state before quest callbacks.
        self.npc_client_removed(index);
        // Quest disconnect callbacks run after saving and party removal, using carried quest items
        // to update shared state and remaining players without altering the departing player's
        // saved quest record.
        let leave_requests = match self.leave_quests(index) {
            Some(outcome) => {
                for (to, packet) in outcome.packets {
                    if to != index
                        && self.slots.get(to).is_some_and(Option::is_some)
                        && let Some(client) = self.game.clients.get_mut(to)
                    {
                        client.queue_packet(&packet);
                    }
                }
                outcome.requests
            }
            None => Vec::new(),
        };
        if self.slots[index].as_ref().is_some_and(|slot| !slot.terminal_save_taken) {
            self.departed.insert(peer, save);
        }
        // Abort the trade after saving.
        self.abort_trade(index);
        // Clear the player's active NPC interaction.
        self.npc_remove_player(index);
        self.area.set_object_interaction(index, false);
        self.sync_warp.clear_client(index);
        // Keep earlier object deletions, the player, its portals and its bodies
        // on one room list. A portal in a later room must wait for that room.
        let act = self.client_act(index);
        let guid = self.game.clients[index].guid;
        if let Some(room) = self.slots[index].as_ref().and_then(|slot| slot.walker.path.room) {
            let world = &mut self.acts[usize::from(act)].as_mut().expect("act loaded").world;
            let loot = self.area.st.loot.as_mut().expect("the live area has items");
            queue_object_deletes(world, loot);
            loot.deleted.push((Some(room as u32), PLAYER_UNIT_TYPE, guid));
        }
        // The pair stays in the act where it was cast, even if the owner travels
        // elsewhere. A detached field end still identifies the pair.
        for slot in self.acts.iter_mut().flatten() {
            slot.world.clear_interact_info(index);
            if slot.world.own_portals(index).is_some() {
                // A same-frame cast must not recreate a portal after its room deletion.
                for portal in slot.world.destroy_player_portals(&mut self.area, index) {
                    frame::unlink_object(&mut self.game, portal.guid);
                }
                queue_object_deletes(&mut slot.world, self.area.st.loot.as_mut().expect("the live area has items"));
                self.area.sync_player_portals(&slot.world);
            }
        }
        self.vacate(index);
        self.peer_mod_outbox.remove(&peer);
        self.peer_injected_packets.remove(&peer);
        self.notify_difficulty_scaling_on_leave();
        if let Err(error) = self.apply_quest_requests(leave_requests) {
            eprintln!("live world: leave quest requests failed: {error}");
        }
    }

    /// Release the rooms, unit and seat of client `index`.
    fn vacate(&mut self, index: usize) {
        let act = self.client_act(index);
        let guid = self.game.clients[index].guid;
        let held: Vec<u32> = self.game.clients[index].adjacent_rooms.clone();
        // Disconnecting releases the client from each room without a map hide.
        // Even the last viewer leaves the room's monster timers running.
        for &held_room in &held {
            if let Some(local) = self.act_slot(act).world.local_room(held_room as usize) {
                let world = &mut self.act_slot_mut(act).world;
                world.clients[local] = world.clients[local].saturating_sub(1);
            }
            self.area.clear_room(&mut self.game, index, held_room, false);
        }
        let (base, count, old_local) = {
            let slot = self.act_slot(act);
            let old_local = self.game.clients[index].room.and_then(|r| slot.world.local_room(r as usize));
            (slot.room_base, slot.world.rooms.len(), old_local)
        };
        {
            let world = &mut self.acts[usize::from(act)].as_mut().expect("act loaded").world;
            if let Err(error) = self.area.map_mut().with_act_slice(base, count, act, |map| world.swap_active(map, old_local, None)) {
                eprintln!("live world: room release failed: {error}");
            }
            world.push_rooms(&mut self.area);
        }
        // A later entrant receives every relationship on each surviving player.
        for client in &mut self.game.clients {
            client.player_list.retain(|entry| entry.guid != guid);
        }
        self.area.remove_player(index);
        self.game.timers.retain(|timer| timer.client != index);
        self.game.update_list.retain(|&unit| unit != index);
        self.game.clients[index] = Client { client_no: index as i32 + 1, party_id: crate::egress::frame::NO_PARTY, ..Client::default() };
        self.slots[index] = None;
    }

    /// Run quest departure callbacks for client `index`.
    fn leave_quests(&mut self, index: usize) -> Option<crate::quest::session::LeaveOutcome> {
        let player = self.area.quests()?.player_by_client(index)?;
        let loot = self.area.st.loot.as_mut()?;
        let data = Arc::clone(&loot.data);
        let inventory = loot.inventory(index);
        // Player-left lookups include the cursor. Per-item callbacks walk the inventory
        // list, which includes both weapon sets but keeps the cursor separate.
        let lookup = crate::world::act45_live::live_quest_items(&data.tables, inventory, self.difficulty);
        let items = inventory
            .items
            .iter()
            .filter(|item| item.mode != crate::item::generate::mode::CURSOR)
            .filter_map(|item| {
                let quest = data.tables.item(item.class_id)?.quest_id();
                (quest != 0).then_some(QuestItem { guid: item.guid, code: item.code, quest })
            })
            .collect();
        self.area
            .with_quests_queued(&mut self.game, |quests, seeds| {
                player_leave_game_with_lookup(quests, LeavingPlayer { player, items }, Some(lookup), seeds)
            })
            .flatten()
    }

    /// Process supported quest requests in order and log unsupported ones.
    fn apply_quest_requests(&mut self, requests: Vec<Request>) -> io::Result<()> {
        for request in requests {
            // A client whose travel waits for its act's build: the request runs after it.
            if self.hold_request(&request) {
                continue;
            }
            if let Some(slot) = &mut self.acts[1]
                && apply_sun_request(&mut slot.env, &request)
            {
                continue;
            }
            match request {
                // Queue stat changes for the client's next update.
                Request::NewSkills { client } => self.add_unit_stat(client, STAT_NEWSKILLS, 1),
                Request::AddStat { client, stat, value } => self.add_unit_stat(client, u32::from(stat), value),
                Request::Sound { client, sound, only_self } => {
                    if self.slots.get(client).is_some_and(Option::is_some) {
                        self.area.attach_player_event_sound(&mut self.game, client, sound, only_self);
                    }
                }
                Request::SaveFile => self.queue_save_files(None),
                Request::SaveBaal { words, .. } => self.queue_save_files(Some(&words)),
                Request::LeaveServer => self.leave_requested = true,
                Request::CancelInteraction { client } => self.cancel_quest_interaction(client),
                Request::TerrorsEndNotice { client, just_completed } => {
                    use crate::quest::{int::TERRORS_END, quest_special, quest_state};
                    if self.slots.get(client).is_some_and(Option::is_some) {
                        let packet = if just_completed {
                            quest_state(TERRORS_END, 1, 0, 0)
                        } else {
                            quest_special(u16::from(TERRORS_END), vec![0; 12])
                        };
                        self.game.clients[client].queue_packet(&packet);
                    }
                }
                Request::SetClientStatus { client, status } => {
                    if let Some(Some(slot)) = self.slots.get_mut(client) {
                        let acts = if self.expansion { 5 } else { 4 };
                        let progress = self.difficulty * acts + status as u8;
                        slot.progression = slot.progression.max(progress);
                    }
                }
                Request::RemoveItem { client, code } => self.remove_quest_item_by_code(client, code),
                Request::Interact { client, unit } => {
                    match unit {
                        Some(u) if u.unit_type == portal::UNIT_OBJECT => {
                            let act = self.client_act(client);
                            if let Some(slot) = self.act_slot_mut(act).world.interact.get_mut(client) {
                                *slot = Some(u.guid);
                            }
                        }
                        None => {
                            for act_slot in self.acts.iter_mut().flatten() {
                                if let Some(slot) = act_slot.world.interact.get_mut(client) {
                                    *slot = None;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Request::RoomPortalFlagAt { near, x, y, on } => {
                    let Some(room) = self.area.st.map.find_better_nearby_room(near.map(|r| r as usize), x, y) else { continue };
                    if let Some(act) = self.act_of_global_room(room) {
                        let world = &mut self.act_slot_mut(act).world;
                        if let Some(local) = world.local_room(room) {
                            world.portal_hold[local] = on;
                        }
                    }
                }
                // Within the same act, return to the encampment or find a level spawn. Carry the
                // requested spawn type across act changes.
                Request::InitLevel { client, level } => self.host_init_level(client, level, 0)?,
                Request::InitLevelTile { client, level, tile } => self.host_init_level(client, level, tile)?,
                Request::Warp { client, level, mode, .. } => self.host_init_level(client, level, mode)?,
                Request::ActTransition { client, npc } => {
                    // Finish effects of this hook (such as Meshif removing the staff parts)
                    // before enabling the waypoint, including after a parked warp resumes.
                    let issued = self.area.with_quests_queued(&mut self.game, |quests, seeds| {
                        let first = quests.requests.len();
                        if let Some(player) = quests.player_by_client(client) {
                            crate::quest::hooks::process_act_transition(quests, player, npc, seeds);
                        }
                        quests.requests.split_off(first)
                    });
                    if let Some(requests) = issued {
                        self.apply_quest_requests(requests)?;
                    }
                }
                Request::TakeRoomStairs { client, room } => {
                    let Some(room) = room else { continue };
                    let stairs = crate::world::object_effects::RoomStairs { client, room, release_room: false };
                    self.with_frame_state(|state, area, game| take_room_stairs(state, area, game, stairs))??;
                }
                // Enable the destination waypoint, including Lut Gholein after travel with Warriv.
                Request::EnableWaypoint { client, level } => {
                    if !self.enable_level_waypoint(client, level) {
                        eprintln!("live world: level {level} has no waypoint to enable for client {client}");
                    }
                }
                Request::HireMerc { client, npc } => self.hire_quest_merc(client, npc),
                Request::RewardItem { client, code, level, quality, must_drop } => {
                    if !self.reward_item_in_inventory(client, code, level, quality, must_drop) {
                        eprintln!("live world: quest reward {code:08x} to client {client} was not given");
                    }
                }
                Request::DestroyPortal { client } => {
                    for act_slot in self.acts.iter_mut().flatten() {
                        crate::world::object_effects::apply_quest_object_request(
                            &mut act_slot.world,
                            &mut self.area,
                            &mut self.game,
                            &Request::DestroyPortal { client },
                        )?;
                    }
                }
                Request::Spawn(crate::quest::Spawn::MonsterAt { class, room, x, y, .. })
                | Request::Spawn(crate::quest::Spawn::MonsterNear { class, room, x, y, .. }) => {
                    self.spawn_quest_monster(class, room, x, y);
                }
                Request::Spawn(crate::quest::Spawn::Found { inner, .. }) => match *inner {
                    crate::quest::Spawn::MonsterAt { class, room, x, y, .. }
                    | crate::quest::Spawn::MonsterNear { class, room, x, y, .. } => {
                        self.spawn_quest_monster(class, room, x, y);
                    }
                    other => {
                        let req = Request::Spawn(other);
                        let mut handled = false;
                        for act_slot in self.acts.iter_mut().flatten() {
                            if crate::world::object_effects::apply_quest_object_request(&mut act_slot.world, &mut self.area, &mut self.game, &req)? {
                                handled = true;
                                break;
                            }
                        }
                        if !handled {
                            eprintln!("live world: quest request not hosted: {req:?}");
                        }
                    }
                },
                other => {
                    let mut handled = false;
                    for act_slot in self.acts.iter_mut().flatten() {
                        if crate::world::object_effects::apply_quest_object_request(&mut act_slot.world, &mut self.area, &mut self.game, &other)? {
                            handled = true;
                            break;
                        }
                    }
                    if !handled {
                        eprintln!("live world: quest request not hosted: {other:?}");
                    }
                }
            }
        }
        for act_slot in self.acts.iter_mut().flatten() {
            crate::world::host::flush_object_updates(&mut act_slot.world, &mut self.game);
        }
        Ok(())
    }

    /// Keep earlier requests out of this act's object dispatcher. A claim can reward several
    /// players, any of whom can spend the points or leave before the next frame.
    fn npc_gossip(&mut self, index: usize, guid: u32, message: u16) {
        let act = self.client_act(index);
        let Some(slot) = self.acts[usize::from(act)].as_mut() else { return };
        let Some(pending) = self.area.quests_mut().map(take_requests) else { return };
        crate::world::act45_live::npc_gossip_with_world(&mut slot.world, &mut self.area, &mut self.game, index, guid, message);

        let quests = self.area.quests_mut().expect("gossip restores quest state");
        let issued = std::mem::replace(&mut quests.requests, pending);
        for request in issued {
            match request {
                Request::NewSkills { client } => self.add_unit_stat(client, STAT_NEWSKILLS, 1),
                Request::AddStat { client, stat, value } if matches!(u32::from(stat), STAT_STATPTS | STAT_NEWSKILLS) => {
                    self.add_unit_stat(client, u32::from(stat), value);
                }
                Request::HireMerc { client, npc } => self.hire_quest_merc(client, npc),
                other => self.area.quests_mut().expect("live quest state").request(other),
            }
        }
    }

    /// Add to a player stat and queue the change for its client.
    fn add_unit_stat(&mut self, client: usize, stat: u32, value: i32) {
        let Some(unit) = self.area.st.units.iter_mut().find(|unit| unit.client == Some(client)) else { return };
        let total = unit.base_stats().get(&stat).copied().unwrap_or(0).wrapping_add(value);
        unit.set(stat, total);
        if let (Ok(id), Some(c)) = (u16::try_from(stat), self.game.clients.get_mut(client)) {
            c.changed_stats.push((id, total as u32));
        }
    }

    /// Queue messages in order for the client.
    pub fn queue(&mut self, peer: Peer, messages: &[ServerMessage]) {
        let Some(index) = self.index(peer) else { return };
        for message in messages {
            self.game.clients[index].queue.queue_message(message);
        }
    }

    /// Whether a Pong is still waiting for this peer's queue to dispatch.
    pub fn pong_pending(&self, peer: Peer) -> bool {
        self.index(peer).is_some_and(|i| self.game.clients[i].queue.pong_pending())
    }

    /// Process one incoming command for this frame.
    pub fn apply(&mut self, peer: Peer, packet: &[u8]) {
        let Some(index) = self.index(peer) else { return };
        // A disconnected client's later commands are not run.
        if self.disconnects.iter().any(|&(pending, _)| pending == peer) {
            return;
        }
        // A save upload whose total reaches the upload limit disconnects its sender, in game as
        // before the join.
        if packet.first() == Some(&0x6C)
            && let Ok(ClientMessage::SaveUpload(upload)) = ClientMessage::decode(packet)
            && upload.save_size >= UPLOAD_TOTAL_LIMIT
        {
            self.kick(index, "save upload total at or above the upload limit");
            return;
        }
        // A client whose travel waits for its act's build: the command runs after the travel.
        if !packet.is_empty() && self.hold_command(index, packet) {
            return;
        }
        if self.game.clients[index].connection_state != STATE_IN_GAME || packet.is_empty() {
            return;
        }
        let prev_act = self.area.st.map.active_act;
        self.area.st.map.active_act = Some(self.client_act(index));
        if d2_mod::has_global_hooks() {
            let mut outbox = std::mem::take(&mut self.mod_outbox);
            let mut injections = std::mem::take(&mut self.packet_injections);
            crate::mods::with_mod_frame_io(&mut outbox, &mut injections, None, || {
                self.apply_in_act(index, packet)
            });
            self.mod_outbox = outbox;
            self.packet_injections = injections;
            self.flush_mod_outbox();
        } else {
            self.apply_in_act(index, packet);
        }
        self.area.st.map.active_act = prev_act;
    }

    /// Movement and legacy point casts share the last accepted coordinate frame.
    /// Stamp in-range requests before checking whether the action can start.
    fn accept_point(&mut self, index: usize, target: Position) -> bool {
        let client = &mut self.game.clients[index];
        let Some(unit_id) = std::num::NonZeroU32::new(client.guid) else { return false };
        let Some(slot) = self.slots[index].as_mut() else { return false };
        let at = client.unit.map(|u| [u.position.0 as u16, u.position.1 as u16]).unwrap_or_else(|| slot.walker.path.subtile());
        match slot.coordinate_movement.validate(self.game.frame, unit_id, at, target) {
            Ok(()) => true,
            Err(correction) => {
                if let Some(reassign) = correction {
                    client.queue_packet(&ServerMessage::Reassign(reassign).encode());
                }
                false
            }
        }
    }

    fn apply_in_act(&mut self, index: usize, packet: &[u8]) {
        // Ignore commands during uninterruptible actions and death. Resurrection requires the dead
        // mode.
        if !self.area.player_packet_gate(index, packet[0]) {
            return;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("checked length"));
        match packet[0] {
            0x01 | 0x03 if packet.len() == 5 => {
                use d2_gs::movement::MoveCommand;
                let (mode, target) = match MoveCommand::decode(packet) {
                    Some(MoveCommand::Walk(point)) => (pmode::WALK, point),
                    Some(MoveCommand::Run(point)) => (pmode::RUN, point),
                    _ => return,
                };
                if self.accept_point(index, target) {
                    self.move_to(index, mode, [target.x, target.y]);
                }
            }
            // Walk or run toward a unit.
            0x02 => {
                self.walk_or_run_to_entity(index, pmode::WALK, packet);
            }
            0x04 => {
                self.walk_or_run_to_entity(index, pmode::RUN, packet);
            }
            // Cancel a channeled skill.
            0x12 => {
                self.cancel_channeled_skill(index, packet);
            }
            // Display a message above the player.
            0x14 => {
                self.overhead_message(index, packet);
            }
            // Send a chat message.
            0x15 => {
                self.chat_message(index, packet);
            }
            // Interact by unit type and GUID. Types of 6 or higher are invalid.
            0x13 if packet.len() == 9 => {
                self.interact_or_pick(index, word(1), word(5), false, true);
            }
            // Waypoint travel requires the waypoint GUID and destination level.
            0x49 if packet.len() == 9 => {
                let (guid, level) = (word(1), u16::from_le_bytes([packet[5], packet[6]]));
                if let Err(error) = self.take_waypoint(index, guid, level) {
                    eprintln!("live world: 0x49 with waypoint {guid} to level {level}: {error}");
                }
            }
            // Begin an NPC interaction and apply any greeting heal.
            0x2F => {
                self.area.npc_state_interact(&mut self.game, index, packet);
            }
            // Cancel dialog by unit type and NPC GUID.
            0x30 if packet.len() == 9 => {
                let act = self.client_act(index);
                let state = self.area.quests().and_then(|q| q.npc_session_state(word(5), index));
                if let Some(act_slot) = self.acts[usize::from(act)].as_mut() {
                    crate::world::act45_live::npc_cancel_with_world(&mut act_slot.world, &mut self.area, &mut self.game, index, word(5));
                }
                // Ending the last active interaction clears the player's temporary inventory so the
                // next gamble screen starts fresh.
                if state.is_some_and(|state| state >= 1) && !self.area.quests().is_some_and(|q| q.npc_busy(word(5), None)) {
                    self.npc_remove_proxy_inventory(index, word(5));
                }
            }
            // Request gossip by NPC GUID and message ID.
            0x31 if packet.len() == 9 => self.npc_gossip(index, word(1), u16::from_le_bytes([packet[5], packet[6]])),
            // Refresh the player's quest data.
            0x40 if packet.len() == 1 => {
                let act = self.client_act(index);
                if let Some(act_slot) = self.acts[usize::from(act)].as_mut() {
                    crate::world::act45_live::refresh_quest_data(&mut act_slot.world, &mut self.area, &mut self.game, index);
                }
            }
            // Handle purchases, sales, identification, repair, hiring, gambling, menu choices and
            // hireling revival.
            0x32 => self.npc_buy(index, packet),
            0x33 => self.npc_sell(index, packet),
            0x34 => self.npc_cain_identify(index, packet),
            0x35 => self.npc_repair(index, packet),
            0x36 => self.npc_hire(index, packet),
            0x37 => self.npc_gamble_confirm(index, packet),
            0x38 => self.npc_menu(index, packet),
            0x62 => self.npc_resurrect(index, packet),
            // Allocate points, play an emote, drop gold or sync position.
            0x3A => self.alloc_stat_point(index, packet),
            0x3B => self.alloc_skill_point(index, packet),
            0x3F => self.play_emote(index, packet),
            0x50 => self.drop_gold(index, packet),
            0x5F => self.sync_position(index, packet),
            // Apply trade checks to cursor, equipment, socket, inventory and belt commands.
            0x17 | 0x18 | 0x19 | 0x1A..=0x1F | 0x21 | 0x23..=0x25 | 0x28..=0x2A | 0x60 | 0x63 => self.move_trade_item(index, packet),
            // Removing a stack item only returns a status that in-game dispatch ignores.
            0x22 => {
                let _ = self.area.remove_stack_item(index, packet);
            }
            // Equip, swap or remove a hireling item.
            0x61 => {
                self.area.merc_equip(&mut self.game, index, packet);
            }
            // Use an item by GUID at the target subtile.
            0x20 if packet.len() == 0xD => {
                let at = [word(5) as i32, word(9) as i32];
                if let Err(error) = self.use_stored_item(index, word(1), at) {
                    eprintln!("live world: 0x20 with item {}: {error}", word(1));
                }
            }
            // Location skills use five bytes [opcode, x, y] for either hand.
            0x05 | 0x08 | 0x0C | 0x0F if packet.len() == 5 => {
                use d2_gs::skill_casts::{CastCommand, CastHand, CastTarget};
                let Some(CastCommand { hand, target: CastTarget::Point { x, y }, .. }) = CastCommand::decode(packet) else { return };
                if !self.area.st.rules.native_d2r && !self.accept_point(index, Position { x, y }) {
                    return;
                }
                self.area.player_skill_at_hand(&self.game, index, hand == CastHand::Left, i32::from(x), i32::from(y));
                self.finish_skill_command(index);
            }
            // Unit skills use nine bytes for either hand.
            0x06 | 0x07 | 0x09 | 0x0A | 0x0D | 0x0E | 0x10 | 0x11 if packet.len() == 9 => {
                // Supply the object's fixed position and current target flag.
                if word(1) == u32::from(portal::UNIT_OBJECT) {
                    let guid = word(5);
                    let act = self.client_act(index);
                    if let Some(object) = self.act_slot(act).world.object(guid) {
                        let [x, y] = object.position;
                        let targetable = object.targetable;
                        self.area.st.combat.summon.set_skill_object(guid, (x, y), targetable);
                    } else {
                        self.area.st.combat.summon.skill_objects.remove(&guid);
                    }
                }
                if let Some(request) = self.area.player_attack_hand(&self.game, index, packet[0], word(1), word(5)) {
                    // Store the skill after the movement attempt, which can replace
                    // the previous target or leave the active path in place.
                    self.walk_or_run_to_entity(index, pmode::RUN, packet);
                    self.area.st.pending_interacts.insert(index, request);
                }
                self.finish_skill_command(index);
            }
            // Extended interaction includes a cursor flag and rejects invalid types and the
            // player's own unit.
            0x16 if packet.len() == 13 => {
                self.interact_or_pick(index, word(1), word(5), word(9) != 0, false);
            }
            // The button ID precedes the high and low halves of the gold amount.
            0x4F if packet.len() == 7 => self.click_button(index, packet),
            // Using an item at player coordinates requires 13 bytes.
            0x26 if packet.len() == 0xD => {
                let (item, use_merc) = (word(1), word(5) != 0);
                let result = self.with_town_portal_cast(index, |area, game, in_town, spawn| {
                    area.use_belt_at(game, index, item, use_merc, in_town, Some(spawn));
                });
                if let Err(error) = result {
                    eprintln!("live world: 0x26 with item {item}: {error}");
                }
            }
            // Apply a scroll, tome or potion to a carried item. A Town Portal scroll opens a
            // portal.
            0x27 => {
                let result = self.with_town_portal_cast(index, |area, game, in_town, spawn| {
                    area.use_item_on_item_at(game, index, packet, Some(in_town), Some(spawn));
                });
                if let Err(error) = result {
                    eprintln!("live world: 0x27: {error}");
                }
            }
            0x3C if packet.len() >= 5 => {
                self.area.select_skill_packet(&mut self.game, index, packet);
            }
            // Activate an object or pick up a quest item.
            0x3D => {
                self.activate_object(index, packet);
            }
            0x3E => {
                self.quest_item_pickup(index, packet);
            }
            // Refresh quests with 0x28, optional 0x50 and the 0x52 quest log.
            0x40 if packet.len() == 1 => self.area.refresh_quest_data(&mut self.game, index),
            0x41 if packet.len() == 1 => self.resurrect_player(index),
            // The remaining utility commands use handlers in `live_world_cmds` and
            // `live_world_social_cmds`.
            0x42 | 0x43 => {
                self.staff_in_orifice_noop(index, packet);
            }
            0x44 => {
                if let Err(error) = self.staff_in_orifice(index, packet) {
                    eprintln!("live world: 0x44 staff in orifice: {error}");
                }
            }
            0x46 => {
                self.npc_interact_merc(index, packet);
            }
            0x47 => {
                self.command_mercenary(index, packet);
            }
            0x48 => {
                self.cutscene_over(index, packet);
            }
            0x4B => {
                self.force_unit_update(index, packet);
            }
            0x4C => {
                self.transmogrify_item(index, packet);
            }
            0x4D => {
                self.reset_npc_intro_flag(index, packet);
            }
            0x51 => {
                self.set_hotkey(index, packet);
            }
            0x53 => {
                self.start_running(index, packet);
            }
            0x54 => {
                self.stop_running(index, packet);
            }
            0x58 => {
                self.mark_quest_done(index, packet);
            }
            0x59 => {
                self.command_npc(index, packet);
            }
            // Party actions carry a target GUID and, for 0x5D, a state. Reject incorrect sizes and
            // actions above 10. The arena restriction on cube recipes is disabled here.
            0x5D if packet.len() == 7 && packet[1] <= 10 => {
                let target = u32::from_le_bytes(packet[3..7].try_into().expect("checked length"));
                self.party_screen(index, packet[1], target, u32::from(packet[2]));
            }
            0x5E if packet.len() == 6 && packet[1] <= 10 => {
                let target = u32::from_le_bytes(packet[2..6].try_into().expect("checked length"));
                self.party_screen(index, packet[1], target, 0);
            }
            _ => {}
        }
    }

    /// Player level for each client, or zero without a player.
    fn player_levels(&self) -> Vec<i32> {
        (0..self.game.clients.len())
            .map(|index| match self.area.st.units.iter().find(|unit| unit.client == Some(index)) {
                Some(unit) => unit.base_stats().get(&STAT_LEVEL).copied().unwrap_or(0),
                None => 0,
            })
            .collect()
    }

    /// Apply a party action and destroy the portal pair on a declaration of hostility.
    fn party_screen(&mut self, index: usize, action: u8, target: u32, arg: u32) {
        let room = self.slots[index].as_ref().and_then(|slot| slot.walker.path.room);
        let inputs = live_party::ScreenInputs {
            levels: self.player_levels(),
            in_town: room.is_some_and(|room| self.is_town_room(room)),
            now: self.game.frame.wrapping_mul(40),
        };
        let outcome = live_party::dispatch_action(&mut self.game, &mut self.party, &inputs, index, action, target, arg);
        if let Some(sound) = outcome.sound {
            self.area.attach_player_event_sound(&mut self.game, index, sound, true);
        }
        self.set_party_order();
        if let Some(quests) = self.area.quests_mut() {
            for p in &mut quests.players {
                if !p.left
                    && let Some(c) = self.game.clients.get(p.client)
                {
                    p.party = c.party_id;
                }
            }
        }
        if outcome.destroy_portal_pair {
            for act_slot in self.acts.iter_mut().flatten() {
                act_slot.world.destroy_player_portals(&mut self.area, index);
            }
        }
        if outcome.bad_params {
            eprintln!("live world: party screen action {action} on {target}: BAD_PARAMS");
        }
    }

    /// Keep party order consistent for experience sharing and item pickup.
    fn set_party_order(&mut self) {
        self.area.st.combat.party_order = Some(self.party.order());
    }

    /// Dispatch interactions by target type. Objects, NPCs and stairs may require an approach. The
    /// area handles item pickups, corpses and trade requests. Missiles and invalid types have no
    /// effect.
    ///
    /// Only 0x13 accepts the player's own GUID. Self-targeting never initiates trade.
    fn interact_or_pick(&mut self, index: usize, unit_type: u32, guid: u32, to_cursor: bool, allow_self: bool) {
        use crate::item::pickup::{UNIT_ITEM, UNIT_PLAYER};
        let own = unit_type == u32::from(UNIT_PLAYER) && guid == self.game.clients[index].guid;
        if unit_type >= 6 || (own && !allow_self) {
            return;
        }
        if unit_type == u32::from(portal::UNIT_OBJECT) {
            if let Err(error) = self.with_frame_state(|state, area, game| interact_object(state, area, game, index, guid, to_cursor)).and_then(|r| r) {
                eprintln!("live world: interact with object {guid}: {error}");
            }
        } else if unit_type == u32::from(crate::world::warp_tile::UNIT_WARP) {
            if let Err(error) = self.with_frame_state(|state, area, game| interact_warp(state, area, game, index, guid)).and_then(|r| r) {
                eprintln!("live world: interact with warp {guid}: {error}");
            }
        } else if unit_type == 1 || (unit_type == u32::from(UNIT_PLAYER) && !own) || unit_type == u32::from(UNIT_ITEM) {
            // A direct click can follow an open or close without an intervening frame.
            let busy = self.act_slot(self.client_act(index)).world.interact_info(index).is_some();
            self.area.set_object_interaction(index, busy);
            let request = WalkRequest::interact(index, unit_type as u8, guid, to_cursor);
            if let Err(error) = self.with_frame_state(|state, area, game| live_world_approach::interact(state, area, game, request)) {
                eprintln!("live world: interact with unit {guid}: {error}");
            }
            if unit_type == u32::from(UNIT_PLAYER) {
                self.start_trades();
            }
        }
    }

    /// The next missile timer reads the owner's room before any player updates run.
    /// Move the unit now and let the normal client update change room subscriptions.
    fn resurrect_player(&mut self, index: usize) {
        let Some(player) = self.player_unit_id(index) else { return };
        if self.area.st.units[player as usize].mode != pmode::DEAD {
            return;
        }
        if self.game.clients[index].hardcore {
            self.request_disconnect(index, EVENT_LEFT);
            return;
        }
        self.stop_walk(index);
        self.area.sync_players_in(&self.game);
        let queued = self.area.st.combat.direct.len();
        let town = self.area.with_ctx(|ctx| ctx.restore_for_resurrection(player));
        // Only this command's attributes precede the direct destination reveal.
        for (to, packet) in self.area.st.combat.direct.split_off(queued) {
            self.game.clients[to].queue_packet(&packet);
        }
        let result = if town == self.act_slot(self.client_act(index)).world.town_level {
            self.with_frame_state(|state, area, game| init_level_in_act(state, area, game, index, town, 0)).flatten()
        } else {
            self.host_init_level(index, town, 0)
        };
        if let Err(error) = result {
            eprintln!("live world: resurrection of client {index} to level {town}: {error}");
        }
        self.area.player_set_idle(index);
        self.area.reselect_after_resurrection(&mut self.game, index, player);
        self.area.sync_players_out(&mut self.game);
    }

    fn finish_skill_command(&mut self, index: usize) {
        self.area.write_back_command_costs(&mut self.game, index);
        // A refused skill or a melee approach can leave movement in progress.
        let mode = self.area.player_mode_mut(index).copied();
        if matches!(mode, Some(pmode::WALK | pmode::RUN | pmode::TOWN_WALK)) {
            return;
        }
        // Charge calculates its route during skill startup, before the first movement callback.
        if mode == Some(pmode::SEQUENCE)
            && let Some(player) = self.player_unit_id(index)
            && let Some(path) = self.area.take_player_combat_path(player)
            && let Some(slot) = self.slots[index].as_mut()
        {
            slot.walker.adopt_combat_path(&mut self.game, index, path);
            return;
        }
        if let Some(slot) = self.slots[index].as_mut() {
            slot.walker.interrupt_motion();
            // Combat owns the skill target. Only point casts replace SP1.
            let [x, y] = kept_sp1(&self.game, index, &slot.walker.path);
            slot.walker.path.set_sp1(x, y);
        }
    }

    fn stop_walk(&mut self, index: usize) {
        if let Some(slot) = self.slots[index].as_mut() {
            slot.walker.interrupt_motion();
            slot.walker.path.set_target(None);
            slot.walker.path.zero_path_points_size();
        }
    }

    /// Set the path target before starting movement and changing mode.
    fn move_to(&mut self, index: usize, mode: u32, target: [u16; 2]) {
        let act = self.client_act(index);
        let Some(slot) = self.slots[index].as_mut() else { return };
        if !self.area.player_move_gate(index, mode) {
            return;
        }
        // If a teleport or knockback moved the player since the last `advance_walkers` pass,
        // sync the walker's path origin before starting a new walk/run from it.
        if let Some(unit) = self.game.clients[index].unit {
            let at = [unit.position.0 as u16, unit.position.1 as u16];
            if at != slot.walker.path.subtile() {
                let room_before = slot.walker.path.room;
                let act_slot = self.acts[usize::from(act)].as_ref().expect("act slot loaded");
                let room = act_slot
                    .world
                    .room_at([i32::from(at[0]), i32::from(at[1])])
                    .map(|local| act_slot.world.global_room(local))
                    .or(room_before);
                let sp1 = kept_sp1(&self.game, index, &slot.walker.path);
                slot.walker.path = DynamicPath::new_player(at[0], at[1], room, PLAYER_SIZE);
                slot.walker.path.room = room;
                slot.walker.path.target = sp1;
                slot.walker.moving = None;
                if room != room_before
                    && let Some(new) = room
                {
                    slot.walker.room_link = crate::unit_guids::next_room_link();
                    let players = players(&self.slots, &self.game, &self.area, &act_slot.world);
                    transition::update_room_client_visibility_with_area(&mut self.game, Some(&self.area), &players, index, room_before, new);
                }
            }
        }
        let Some(slot) = self.slots[index].as_mut() else { return };
        // A coordinate order changes the destination but leaves the pending action for arrival.
        start_path(&mut slot.walker, &mut self.area, &mut self.game, index, mode, Destination::Point(target));
    }

    /// The frame state of a command handled outside the frame loop.
    fn with_frame_state<R>(&mut self, run: impl FnOnce(&mut FrameState<'_>, &mut Area, &mut Game) -> R) -> io::Result<R> {
        let mut gate_travel = Vec::new();
        let mut state = FrameState {
            npc: &mut self.npc,
            npc_seed: self.rng.npc_control(),
            acts: &mut self.acts,
            client_acts: &self.client_acts,
            slots: &mut self.slots,
            waypoints: &mut self.waypoints,
            portal_flags: &mut self.portal_flags,
            gate_travel: Some(&mut gate_travel),
            error: None,
        };
        let result = run(&mut state, &mut self.area, &mut self.game);
        if let Some(error) = state.error {
            return Err(error);
        }
        if !gate_travel.is_empty() {
            self.apply_quest_requests(gate_travel)?;
            self.sync_cutscene_flags();
        }
        Ok(result)
    }

    /// Check the 50-subtile range before using a stored item. A Town Portal replaces the previous
    /// pair. A Token of Absolution resets skills and stats and plays sound 2 without consuming
    /// Akara's respec.
    fn use_stored_item(&mut self, index: usize, item: u32, at: [i32; 2]) -> io::Result<()> {
        let Some(slot) = self.slots[index].as_ref() else { return Ok(()) };
        let position = slot.walker.path.subtile().map(i32::from);
        if (position[0] - at[0]).abs() > USE_ITEM_RANGE || (position[1] - at[1]).abs() > USE_ITEM_RANGE {
            return Ok(());
        }
        let mut respec = false;
        self.with_town_portal_cast(index, |area, game, in_town, spawn| {
            if let Some((_, want_respec)) = area.use_stored_item_with_respec(game, index, item, in_town, Some(spawn)) {
                respec = want_respec;
            }
        })?;
        if respec {
            self.respec_player(index);
            self.area.consume_respec_token(&mut self.game, index, item);
        }
        Ok(())
    }

    /// Run an item or skill use with the portal restrictions and a callback. A cast at the player's
    /// position replaces the previous portal pair, links the new portals and plays the cast sound.
    fn with_town_portal_cast(
        &mut self,
        index: usize,
        run: impl FnOnce(&mut Area, &mut Game, bool, &mut dyn FnMut(&mut crate::path::CollisionMap) -> bool),
    ) -> io::Result<()> {
        self.with_frame_state(|state, area, game| state.with_town_portal_cast(area, game, index, false, run))?
    }

    /// Each changed act rechecks every controlled player's equipment, even in other acts.
    /// Only the timer is restricted to in-game clients in this act.
    fn update_act_environments(&mut self) {
        for act in 0..self.acts.len() {
            let Some(slot) = self.acts[act].as_mut() else { continue };
            if !slot.env_active || !slot.env.update_cycle_index(act as u8) {
                continue;
            }
            let time = slot.env.time_of_day();
            let packet = ServerMessage::ActTimer(s2c::ActTimer { index: time.cycle_index, ticks: time.ticks, eclipse: u8::from(time.eclipse) }).encode();
            for index in frame::client_list_order(&self.game) {
                if self.game.clients[index].unit.is_none() {
                    continue;
                }
                let Some(player) = self.player_unit_id(index) else { continue };
                self.area.with_ctx(|ctx| ctx.refresh_carried_equipment(player));
                // The refresh links the player now. Later updates in the same room
                // precede the inventory packets, while the clock goes out directly.
                frame::link_unit(&mut self.game, index);
                if self.game.clients[index].connection_state == STATE_IN_GAME && usize::from(self.client_act(index)) == act {
                    self.game.clients[index].queue_packet(&packet);
                }
            }
        }
    }

    /// Vacated slots stay allocated until disposal. Before the first placement only the
    /// initial frame number advances. Occupied worlds run through the regular player pass.
    pub(super) fn advance_if_vacant(&mut self, frame: u32) -> io::Result<()> {
        if !self.slots.is_empty() && self.slots.iter().all(Option::is_none) {
            self.frame(frame, BTreeMap::new())?;
        }
        Ok(())
    }

    /// Run one frame and process death requests. Return peers that entered connection state 4.
    pub fn frame(&mut self, game_frame: u32, room_output: BTreeMap<Peer, Vec<ServerMessage>>) -> io::Result<Vec<Peer>> {
        if d2_mod::has_global_hooks() {
            let mut outbox = std::mem::take(&mut self.mod_outbox);
            let mut injections = std::mem::take(&mut self.packet_injections);
            if d2_server_drlg::ragdoll_mod::is_ragdoll_active() {
                d2_server_drlg::ragdoll_mod::set_active_vortexes(self.area.active_ragdoll_vortexes());
            }
            // Run `lifecycle.frame_tick` with the live authoritative world bridge bound so
            // corpse transport / world-query mods can synchronously inspect and land corpses
            // before this frame's skills, combat, and AI run.
            self.area.with_live_world_bridge(|bridge| {
                crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(bridge), || {
                    crate::mod_hooks::dispatch_frame_tick(u64::from(game_frame));
                });
            });
            let result = crate::mods::with_mod_frame_io(&mut outbox, &mut injections, None, || {
                self.frame_inner(game_frame, room_output)
            });
            self.mod_outbox = outbox;
            self.packet_injections = injections;
            self.flush_mod_outbox();
            result
        } else {
            self.frame_inner(game_frame, room_output)
        }
    }

    fn frame_inner(&mut self, game_frame: u32, room_output: BTreeMap<Peer, Vec<ServerMessage>>) -> io::Result<Vec<Peer>> {
        self.refresh_terror_zone(None)?;
        // Room output queues before the frame. Resume travel first to approximate the timing of
        // synchronous act loading.
        let resume = crate::stall_profile::span("resume travel");
        self.resume_parked_travel()?;
        drop(resume);
        for (peer, messages) in room_output {
            self.queue(peer, &messages);
        }
        let before: Vec<u32> = self.game.clients.iter().map(|client| client.connection_state).collect();
        self.update_act_environments();
        // Trade timers (event 13) run slightly early, before the area dispatches its timers.
        self.trade_timers(game_frame);
        // Keep quest player rooms, party ids, quest items, and room adjacency synced before the
        // frame's combat/AI/kill hooks run.
        if let Some(mut quests) = self.area.st.quests.take() {
            let _sync = crate::stall_profile::span("sync quest state");
            for act_slot in self.acts.iter().flatten() {
                crate::world::object_effects::sync_quest_state(&act_slot.world, &self.area, &self.game, &mut quests);
            }
            self.area.st.quests = Some(quests);
        }
        self.game.frame = game_frame.wrapping_sub(1);
        let state = RefCell::new(FrameState {
            npc: &mut self.npc,
            npc_seed: self.rng.npc_control(),
            acts: &mut self.acts,
            client_acts: &self.client_acts,
            slots: &mut self.slots,
            waypoints: &mut self.waypoints,
            portal_flags: &mut self.portal_flags,
            gate_travel: None,
            error: None,
        });
        self.area
            .game_loop_with_inits(
                &mut self.game,
                &mut |area, game| {
                    let _prepare = crate::stall_profile::span("prepare");
                    let mut state = state.borrow_mut();
                    if state.error.is_none()
                        && let Err(error) = prepare(&mut state, area, game)
                    {
                        state.error = Some(error);
                    }
                    Ok(())
                },
                &mut |st, game, room, effect| {
                    let mut state = state.borrow_mut();
                    if let Some(slot) = state.acts.iter_mut().flatten().find(|slot| slot.world.local_room(room).is_some()) {
                        crate::world::object_effects::apply_tower_chest_effect(&mut slot.world, st, game, room, effect);
                    }
                },
                &mut |area, game| {
                    let _walkers = crate::stall_profile::span("advance walkers");
                    let mut state = state.borrow_mut();
                    // Finish missile placement before movement and this frame's room updates.
                    if let Err(error) = place_missile_packs(&mut state, area, game) {
                        state.error.get_or_insert(error);
                    }
                    // Baal's death effect places Tyrael and releases the chamber before the
                    // current room update. Later kills still need the pass before cleanup.
                    if let Some(act5) = state.acts[4].as_mut()
                        && area.quests().is_some_and(|q| q.requests.iter().any(|r| matches!(r, Request::SpawnTyrael { .. })))
                        && let Err(error) = crate::world::act45_live::apply_room_holds(&mut act5.world, area, game)
                    {
                        state.error.get_or_insert(error);
                    }
                    for portal in std::mem::take(&mut area.st.combat.extra.portals) {
                        if let Some(slot) = state.acts.iter_mut().flatten().find(|slot| slot.world.local_room(portal.room).is_some()) {
                            crate::world::act45_live::open_missile_portal(&mut slot.world, area, game, portal);
                        }
                    }
                    if state.error.is_none() {
                        if let Some(slot) = state.acts[0].as_mut() {
                            crate::world::object_effects::resolve_countess_death(&mut slot.world, area, game);
                        }
                        match advance_walkers(&mut state, area, game) {
                            Ok(arrivals) => return Ok(arrivals),
                            Err(error) => state.error = Some(error),
                        }
                    }
                    Ok(Vec::new())
                },
                &mut |area, game| {
                    let mut state = state.borrow_mut();
                    queued_object_operates(&mut state, area, game);
                    if !area.st.rules.native_d2r && state.error.is_none()
                        && let Err(error) = state.drain_world_skill_uses(area, game)
                    {
                        state.error = Some(error);
                    }
                },
                &mut |area, game| {
                    let mut state = state.borrow_mut();
                    if let Some(act1) = state.acts[0].as_mut() {
                        area.resolve_cain_cage(&mut act1.world, game);
                    }
                    if let Some(act5) = state.acts[4].as_mut() {
                        crate::world::act45_live::tick_barricade_prisoners(&mut act5.world, area, game);
                        area.resolve_anya_river_portal(&mut act5.world, game);
                    }
                },
                &mut |area, game| {
                    let _objects = crate::stall_profile::span("object timers");
                    let mut state = state.borrow_mut();
                    for index in 0..state.slots.len() {
                        sync_combat_path(&mut state, area, game, index);
                    }
                    finish_skill_teleports(&mut state, area, game);
                    // Monster turns can append interactions to the same queue.
                    queued_object_operates(&mut state, area, game);
                    for act_slot in state.acts.iter_mut().flatten() {
                        crate::world::host::object_timers(&mut act_slot.world, area, game)?;
                    }
                    Ok(())
                },
                &mut |area, game, index| {
                    let mut state = state.borrow_mut();
                    refresh_move_targets(&state, area, game);
                    send_drlg_deletes(&state, game, index);
                    if state.slots.get(index).is_some_and(Option::is_some) {
                        state.npc.stage_shop_updates(area, index, game.clients[index].guid);
                    }
                    Ok(())
                },
                &mut |area, game, index| {
                    let _room_change = crate::stall_profile::span("room change");
                    let mut state = state.borrow_mut();
                    if state.error.is_none()
                        && let Err(error) = room_change(&mut state, area, game, index)
                    {
                        state.error = Some(error);
                    }
                    Ok(())
                },
                &mut |area, game, unit, recipient| {
                    let state = state.borrow();
                    let world = &state.act_slot(state.client_act(unit)).world;
                    let players = players(&state.slots, game, area, world);
                    transition::player_init(game, Some(area), &players, unit, recipient)
                },
                &mut |area, game, request| {
                    let mut state = state.borrow_mut();
                    if state.error.is_none()
                        && let Err(error) = retry_interact(&mut state, area, game, request)
                    {
                        state.error = Some(error);
                    }
                },
            )
            .map_err(io::Error::from)?;
        if let Some(error) = state.into_inner().error {
            return Err(error);
        }
        // Unit timers can change speed after movement. Keep the completed step's vector
        // and update the path speed before another order can reuse the path.
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if let Some(slot) = slot {
                slot.walker.refresh_velocity(&self.area, index);
            }
        }
        // Native item and itemless skills resolve after the area completes its turn.
        if !self.area.st.combat.world_skill_uses.is_empty() {
            self.with_frame_state(|state, area, game| state.drain_world_skill_uses(area, game))??;
        }
        // Handle trade requests triggered by players reaching their targets.
        self.start_trades();
        self.npc_finish_updates();
        self.npc_level_changes();
        self.npc_check_level_ups();
        // Release pending room deletions in all loaded acts after unit updates.
        for act_slot in self.acts.iter_mut().flatten() {
            act_slot.world.drlg_deletes.clear();
        }
        if let Some(act1) = self.acts[0].as_mut() {
            self.area.resolve_cain_rescue(&mut act1.world, &mut self.game);
        }
        if let Some(act5) = self.acts[4].as_mut() {
            self.area.resolve_anya_actions(&mut act5.world, &mut self.game);
        }
        // Frame count controls when timers run. Their elapsed-time checks use
        // the same clock as the events that armed them.
        if self.game.frame % 20 == 0 {
            let tick_ms = self.area.st.ai.host_tick();
            let worlds = self.acts.each_mut().map(|slot| slot.as_mut().map(|s| &mut s.world));
            crate::world::act45_live::process_quest_timers_in_acts(worlds, &mut self.area, &mut self.game, tick_ms);
        }
        // Catch decisions made outside the monster timer pass.
        if let Some(act5) = self.acts[4].as_mut() {
            crate::world::act45_live::tick_barricade_prisoners(&mut act5.world, &mut self.area, &mut self.game);
            crate::world::act45_live::apply_room_holds(&mut act5.world, &mut self.area, &mut self.game)?;
        }
        // Clean up idle rooms in all loaded acts after unit updates.
        let cleanup = crate::stall_profile::span("cleanup idle rooms");
        for act_slot in self.acts.iter_mut().flatten() {
            self.area.with_room_retirement(&mut self.game, |area, frame| act_slot.world.cleanup_idle_rooms(area, frame))?;
        }
        drop(cleanup);
        self.area.free_unused_items(self.game.frame);
        self.drain_death_requests()?;
        // The requests the frame's quest hooks made (kills, NPC talks, timers).
        let requests = self.area.quests_mut().map(take_requests).unwrap_or_default();
        let quests = crate::stall_profile::span("quest requests");
        self.apply_quest_requests(requests)?;
        drop(quests);
        // Copy pending cutscenes to slots and inventories so busy checks block trade.
        self.sync_cutscene_flags();
        self.area.sync_monster_statuses(&mut self.game)?;
        self.area.sync_warlock_states(&mut self.game, &before)?;
        Ok(self
            .game
            .clients
            .iter()
            .zip(before)
            .enumerate()
            .filter(|(_, (client, before))| *before != STATE_IN_GAME && client.connection_state == STATE_IN_GAME)
            .filter_map(|(index, _)| self.slots[index].as_ref().map(|slot| slot.peer))
            .collect())
    }

    fn client_of_unit(&self, unit: u32) -> Option<usize> {
        self.area.st.units.get(unit as usize).and_then(|unit| unit.client)
    }

    /// Finish host-owned path changes, process death saves and return resurrected players to town.
    fn drain_death_requests(&mut self) -> io::Result<()> {
        let mut requests = std::mem::take(&mut self.area.st.combat.death);
        for id in requests.snap_paths.drain(..) {
            if let Some(unit) = self.area.st.units.get(id as usize)
                && matches!(unit.mode, pmode::DEATH | pmode::DEAD)
                && let Some(index) = unit.client
                && let Some(slot) = self.slots[index].as_mut()
            {
                slot.walker.path.snap_position_to_tile(self.area.map());
            }
        }
        for unit in requests.saves.drain(..) {
            if let Some(index) = self.client_of_unit(unit)
                && let Some(slot) = self.slots[index].as_mut()
            {
                // Mark the player dead in the save header.
                slot.died = true;
                self.death_saves.push(slot.peer);
            }
        }
        // Only kills queued after the client pass remain for the next update.
        requests.drain_arena_kills(&self.area.st.units, &mut self.game);
        for (unit, level) in requests.town_warps {
            let Some(index) = self.client_of_unit(unit) else { continue };
            self.host_init_level(index, level, 0)?;
        }
        Ok(())
    }

    /// Spawn in the current act's town. Reveal the room, flag the teleport and update visibility
    /// before the next client update changes rooms.
    fn warp_to_start(&mut self, index: usize) -> io::Result<()> {
        let act = self.client_act(index);
        let (room, start) = self.resolve_act_start(act)?;
        let local_room = self.act_slot(act).world.local_room(room).expect("start room in act");
        let Some(slot) = self.slots[index].as_mut() else { return Ok(()) };
        let [x, y] = start.map(|v| v as u16);
        let room_before = slot.walker.path.room;
        let path = &mut slot.walker.path;
        path.target = kept_sp1(&self.game, index, path);
        if !path.finish_relocation(self.area.map(), Some(room), start) {
            return Err(io::Error::other("town spawn outside the destination rooms"));
        }
        slot.walker.moving = None;
        slot.walker.do_update = false;
        if room_before != Some(room) {
            slot.walker.room_link = crate::unit_guids::next_room_link();
        }
        self.area.relocate_player_to_room(index, start[0], start[1], Some(room as u32));
        self.game.clients[index].unit_room = Some(room as u32);
        if let Some(unit) = self.game.clients[index].unit.as_mut() {
            unit.position = (u32::from(x), u32::from(y));
        }
        // Reveal immediately. The owner receives the reassignment in the player
        // update, including when the client hides its old room after a quest warp.
        let reveal = transition::map_reveal(&self.act_slot(act).world, local_room);
        self.game.clients[index].queue_packet(&reveal);
        frame::link_unit(&mut self.game, index);
        let client = &mut self.game.clients[index];
        client.teleported = Some(portal::reassign(client.guid, [x, y]));
        if room_before != Some(room) {
            let players = players(&self.slots, &self.game, &self.area, &self.act_slot(act).world);
            let path = &mut self.slots[index].as_mut().expect("active slot").walker.path;
            transition::update_player_path_visibility(&mut self.game, Some(&self.area), &players, index, path);
        }
        self.area.record_player_relocation(index, (start[0], start[1]));
        Ok(())
    }

    /// The peers whose death requested a save since the last call.
    pub fn take_death_saves(&mut self) -> Vec<Peer> {
        std::mem::take(&mut self.death_saves)
    }

    /// Drain command-triggered disconnects with their departure event types.
    pub fn take_disconnect_requests(&mut self) -> Vec<(Peer, u8)> {
        std::mem::take(&mut self.disconnects)
    }

    /// Ignore further commands from this client. At frame end the host announces
    /// [`DISCONNECT_TIMED_OUT`], saves the character and sends 0xB0 to the client. Other players
    /// continue.
    pub(crate) fn kick(&mut self, index: usize, why: &str) {
        eprintln!("live world: client {index} disconnected: {why}");
        self.request_disconnect(index, DISCONNECT_TIMED_OUT);
    }

    /// Defer a command-triggered disconnect until all commands for the frame have run.
    fn request_disconnect(&mut self, index: usize, reason: u8) {
        let Some(peer) = self.slots.get(index).and_then(Option::as_ref).map(|slot| slot.peer) else {
            return;
        };
        if !self.disconnects.iter().any(|&(pending, _)| pending == peer) {
            self.disconnects.push((peer, reason));
        }
    }

    /// Return queued packets in send order assuming all sends succeed. Hosts use
    /// [`Self::flush_with`].
    #[cfg(test)]
    pub(crate) fn flush(&mut self, peer: Peer, send_status_updates: bool) -> Vec<Vec<u8>> {
        let mut nodes = Vec::new();
        self.flush_with(peer, send_status_updates, &mut |bytes| {
            nodes.push(bytes.to_vec());
            bytes.len().max(1)
        });
        nodes
    }

    /// Flush the entire queue for a closed game. A zero return from `send` indicates failure.
    pub fn flush_with(
        &mut self,
        peer: Peer,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> crate::egress::flush::FlushOutcome {
        self.flush_with_game_type(peer, GameType::Closed, send_status_updates, send)
    }

    /// Open hosts send save parts separately and dispatch at most three queued nodes per call.
    pub fn flush_with_game_type(
        &mut self,
        peer: Peer,
        game_type: GameType,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> crate::egress::flush::FlushOutcome {
        self.flush_packets(peer, game_type, send_status_updates, send, None)
    }

    /// Count queued sends against the same client streak as paced and immediate saves.
    pub fn flush_open(
        &mut self,
        peer: Peer,
        transfer: &mut SaveTransfer,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> flush::FlushOutcome {
        self.flush_packets(peer, GameType::OpenHost, send_status_updates, send, Some(transfer))
    }

    fn flush_packets(
        &mut self,
        peer: Peer,
        game_type: GameType,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
        transfer: Option<&mut SaveTransfer>,
    ) -> flush::FlushOutcome {
        let Some(index) = self.index(peer) else { return Default::default() };
        // The vitals pass reads the gold the command handlers left.
        self.area.sync_vitals_gold(&mut self.game);
        let frame_no = self.game.frame as i32;
        let client = &mut self.game.clients[index];
        let state = client.connection_state;
        let Client { queue, room_ticker, basics, unit, .. } = client;
        let mut status = |queue: &mut PacketQueue| {
            vitals::send_player_vital_stats(room_ticker, basics, unit.as_ref(), frame_no, queue);
        };
        flush::flush_client_with_save(
            queue, game_type, send_status_updates, state, &mut status, send, transfer,
        )
    }

    /// Other players still in this game, newest first. A retained terminal
    /// image is not a live player, even while its connection is draining.
    pub fn cleanup_peers(&self, departing: Peer) -> Vec<Peer> {
        let active = || self.slots.iter().rev().flatten().filter(|slot| !slot.terminal_save_taken);
        if !active().any(|slot| slot.peer == departing) {
            return Vec::new();
        }
        active().map(|slot| slot.peer).filter(|&peer| peer != departing).collect()
    }

    /// Collect the current or final save state for `peer`.
    pub fn save_state(&mut self, peer: Peer) -> LiveSave {
        self.save_state_with_inventory(peer, None)
    }

    fn save_state_with_inventory(&mut self, peer: Peer, staged: Option<&crate::item::pickup::Inventory>) -> LiveSave {
        let Some(index) = self.index(peer) else {
            return self.departed.get(&peer).cloned().unwrap_or_default();
        };
        let items_live = self.slots[index].as_ref().is_some_and(|slot| slot.items_live);
        let mut save = LiveSave { init_seed: Some(self.rng.map_seed()), ..LiveSave::default() };
        // A player can still change selections without a restored item list. No live item
        // ID can refer to a carried index in that case.
        let loot = self.area.st.loot.as_mut().expect("the live area has items");
        let inventory = staged.unwrap_or_else(|| loot.inventory(index));
        // Resolve item indices in the same order used for the native snapshot. During an
        // unfinished trade the backup excludes mirrored offers and retains the owner's originals.
        let native = self.slots[index].as_ref().is_some_and(|slot| slot.native_items).then(|| {
            inventory.trade.native_backup.clone().unwrap_or_else(|| crate::item::native::ordered(&inventory.items, inventory.primary_weapon))
        });
        let items = if items_live { native.as_deref().unwrap_or(&inventory.items) } else { &[] };
        let guids: Vec<_> = live_world_cmds::carried_guids(items).collect();
        save.hands = Some(super::save_file::SavedHands::capture(&inventory.hands, &guids));
        // Checkpoints and the departure save must agree with the seller snapshot while
        // the live inventory still excludes the unconfirmed proceeds.
        let pending = self.slots[index].as_ref().and_then(|slot| slot.pending_sale.as_ref());
        let gold = pending.map_or(inventory.gold, |sale| sale.payout(inventory.gold).0);
        if let Some(slot) = &self.slots[index] {
            save.hotkeys = slot.hotkeys.to_saved_image(items);
        }
        if let Some(items) = &native {
            use crate::item::{equip::body, generate::mode};
            save.native_first_arm = items.iter()
                .find(|item| item.mode == mode::EQUIPMENT && matches!(item.body_loc, body::RIGHT_ARM | body::LEFT_ARM))
                .map(|item| item.body_loc);
            save.stats.push((STAT_GOLD, gold));
            save.native_items = Some(
                self.chosen_corpse(index)
                    .map_err(|_| "cannot select native corpse".to_owned())
                    .and_then(|body| super::native_items::capture(&self.area, index, items, body)),
            );
            if self.area.st.rules.native_d2r && self.game.clients[index].class == 7 {
                save.bound_demon = Some(self.area.bound_demon_save_data(index));
            }
        } else if items_live {
            save.carried = Some((loot.carried_item_list(index), gold));
            // Save the most valuable body or an empty list. Preserve an unloaded corpse block
            // unless a new body holds items.
            let corpse_live = self.slots[index].as_ref().is_some_and(|slot| slot.corpse_live);
            save.corpse = match self.saved_corpse(index) {
                Ok(Some(body)) => Some(Some(body)),
                Ok(None) if corpse_live => Some(None),
                Ok(None) | Err(()) => None,
            };
        } else {
            save.stats.push((STAT_GOLD, gold));
        }
        if let Some(unit) = self.area.st.units.iter().find(|unit| unit.client == Some(index)) {
            save.active_states = unit.states.active_mask();
            let base = unit.base_stats();
            for stat_id in [0u32, 1, 2, 3, STAT_MAXHP, STAT_MAXMANA, STAT_MAXSTAMINA] {
                if let Some(&value) = base.get(&stat_id)
                    && value > 0
                {
                    save.stats.push((stat_id, value));
                }
            }
            save.stats.push((STAT_EXPERIENCE, unit.stat(STAT_EXPERIENCE)));
            save.stats.push((STAT_LEVEL, unit.stat(STAT_LEVEL)));
            save.stats.push((STAT_HITPOINTS, unit.stat(STAT_HITPOINTS)));
            // An explicit zero clears the mana carried over from the loaded save.
            save.stats.push((STAT_MANA, base.get(&STAT_MANA).copied().unwrap_or(0)));
            save.stats.push((STAT_STATPTS, base.get(&STAT_STATPTS).copied().unwrap_or(0)));
            save.stats.push((STAT_NEWSKILLS, base.get(&STAT_NEWSKILLS).copied().unwrap_or(0)));
            save.stats.push((STAT_GOLDBANK, base.get(&STAT_GOLDBANK).copied().unwrap_or(0)));
            let stat_save = &self.area.st.loot.as_ref().expect("the live area has items").data.tables.stat_save;
            save.stats.extend(extra_saved_stats(base, stat_save));
            if self.slots.get(index).and_then(Option::as_ref).is_some_and(|slot| slot.skills_dirty)
                && let Some(tables) = self.npc.tables.as_ref()
            {
                let class_id = i32::from(self.game.clients[index].class);
                let learned = self.area.st.combat.skill_levels.get(&unit.id);
                let mut ranks = vec![0u8; usize::from(super::save_file::MAX_SKILLS_PER_CLASS)];
                for (slot_idx, (skill_id, _)) in tables
                    .skill_alloc
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| i32::from(r.charclass) == class_id)
                    .enumerate()
                {
                    if let Some(dst) = ranks.get_mut(slot_idx) {
                        let lvl = learned.and_then(|m| m.get(&(skill_id as i32))).copied().unwrap_or(0);
                        *dst = lvl.clamp(0, 255) as u8;
                    }
                }
                save.skills = Some(ranks);
            }
        }
        if let Some(quests) = self.area.quests()
            && let Some(player) = quests.player_by_client(index)
            && let Some(record) = player_record(quests, player)
        {
            save.quests = Some((self.difficulty, *record));
            let unit = &quests.players[player];
            save.intro = Some(super::save_file::NpcIntroBanks { difficulty: self.difficulty, spoken: unit.spoken, intro2: unit.intro2 });
        }
        if native.is_none() {
            let merc = self.area.merc_save_data(index).map(|data| {
                let items = self.area.st.loot.as_mut().map(|loot| loot.hireling_item_list(data.guid)).unwrap_or_default();
                let header = super::save_file::MercHeader {
                    seed: data.seed,
                    name_index: data.name_index,
                    hireling_id: data.hireling_id,
                    experience: data.experience,
                    dead: data.dead,
                };
                (header, items)
            });
            save.pets = Some(super::save_file::SessionPets { merc, golem: self.area.golem_save_data(index) });
        }
        if let Some(words) = self.waypoints.get(index) {
            save.waypoints = Some((self.difficulty, *words));
        }
        save.act = self.client_acts.get(index).copied();
        if let Some(slot) = self.slots.get(index).and_then(Option::as_ref) {
            save.died = slot.died;
            save.progression = slot.progression;
        }
        save
    }

    /// Release the terminal snapshot whether the host takes it before or after departure.
    pub fn forget(&mut self, peer: Peer) {
        self.finish_realm_sale(peer, false);
        self.peer_mod_outbox.remove(&peer);
        self.peer_injected_packets.remove(&peer);
        if let Some(slot) = self.slots.iter_mut().flatten().find(|slot| slot.peer == peer) {
            slot.terminal_save_taken = true;
        }
        self.departed.remove(&peer);
    }
}

#[path = "live_world_admission.rs"]
mod live_world_admission;
#[path = "live_party.rs"]
mod live_party;
#[path = "live_trade.rs"]
mod live_trade;
#[path = "shared_stash.rs"]
mod shared_stash;
#[path = "live_chest.rs"]
mod live_chest;

pub(crate) fn run_object_drops(world: &mut World<'_>, st: &mut crate::monster::live::State, game: &Game) {
    live_chest::object_drops(world, st, game);
}
#[path = "live_world_npc.rs"]
mod live_world_npc;
#[path = "live_world_corpse.rs"]
mod live_world_corpse;
#[path = "live_world_points.rs"]
mod live_world_points;
#[path = "live_quest_view.rs"]
pub(crate) mod live_quest_view;
#[path = "live_world_act.rs"]
mod live_world_act;
#[path = "live_world_clone.rs"]
pub(crate) mod live_world_clone;
#[path = "live_world_terror.rs"]
mod live_world_terror;
#[path = "live_world_cmds.rs"]
mod live_world_cmds;
#[path = "live_world_approach.rs"]
mod live_world_approach;
#[path = "live_world_social_cmds.rs"]
mod live_world_social_cmds;
#[path = "live_world_debug.rs"]
mod live_world_debug;
#[path = "world_commands.rs"]
pub mod world_commands;
pub use live_world_debug::{DebugCommand, DebugReply, DebugValue};

#[cfg(test)]
#[path = "live_world_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "live_world_sp1_tests.rs"]
pub(crate) mod sp1_tests;
#[cfg(test)]
#[path = "live_world_clone_tests.rs"]
mod clone_tests;
#[cfg(test)]
#[path = "live_world_pet_order_tests.rs"]
mod pet_order_tests;
#[cfg(test)]
#[path = "live_world_prepare_tests.rs"]
mod prepare_tests;
#[cfg(test)]
#[path = "live_world_interact_tests.rs"]
mod interact_tests;

#[cfg(test)]
#[path = "live_world_corpse_tests.rs"]
mod corpse_tests;

#[cfg(test)]
#[path = "live_world_itemtail_tests.rs"]
mod itemtail_tests;

#[cfg(test)]
#[path = "maggot_lair_tests.rs"]
mod maggot_lair_tests;

#[cfg(test)]
#[path = "live_world_quest_admission_tests.rs"]
mod quest_admission_tests;

#[cfg(test)]
#[path = "live_world_resistance_scroll_tests.rs"]
mod resistance_scroll_tests;

#[cfg(test)]
#[path = "live_world_command_tests.rs"]
mod command_tests;
