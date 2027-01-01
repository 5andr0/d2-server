use std::{
    fs,
    io::{self, Read},
    num::{NonZeroU16, NonZeroU32, NonZeroU64, NonZeroUsize},
    ops::Range,
    path::Path,
    sync::{Arc, mpsc::Sender},
    time::SystemTime,
};

use d2_items::item_codec::ItemSaveData;
use d2_save::{item_save::{ ItemInventoryFootprint, ItemSaveTables, ItemSectionError, SavedCompactPlacement, SavedItemRecord, SavedPlayerItems, read_item_section_records, read_validated_player_items, validate_expansion_tail, validate_inventory_and_corpse, }, layout::item_lists::Params as ItemListParams, save_header::{HEADER_LEN, SaveHeader, SavedHireling, SavedSkillSelection}, save_sections::{ CharacterSectionError, CountedCharacterSections, NpcIntroductions, SKILL_COUNT, initialize_empty_v96_save, read_npc_introductions, read_quests, read_waypoint_history, read_waypoints, replace_parameterless_stat, }};
use d2_tables::table::Table;
use crate::{
    data_source::{DataKind, DataSource, read_save_with_layout},
    monster::live::combat::merc_load::HirelingTables,
    multi_peer::{
        AuthorizedPeer, ConnectionId, DepartureCause, MultiPeerApplication, Peer, PeerIdentity,
        PeerInput, PeerReply, ReadyOwnerWalk, ResidentClearPosition,
    },
    session::{Application, ApplicationLoad, JoinTicket},
    transport::QueuedMessageBudget,
};
use d2_gs::{d2gs::Position, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}, monsters::{Life128, UNIT_MONSTER, mode}, movement::{MoveCommand, UnitUpdate}, skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget}, unit_states::{SendWidth, StateMessage, StateStat}};
use d2_items::items::ItemCode;
use same_file::Handle;

use crate::{
    preset_resources::{
        AuthoredPresetStartSeed, ValidatedLevelPreset, load_level_collision_inputs,
        load_seeded_collision_inputs,
    },
    seed::streams::{FORCED_SEED_SENTINEL, GameRng, HostClock, UnitType},
    tile_collision::{
        PreparedRoomTopology, PresetCollisionGrid, RoomIdentity, compose_preset_collision,
        compose_seeded_preset_collision,
    },
};

mod act_timer;
mod appearance;
mod bootstrap;
mod companion;
mod coordinate_movement;
mod egress_client;
mod encounter;
mod experience_bin;
mod generated_floor;
mod hosted_world;
mod ground_sweep;
mod hotkeys;
mod inventory;
mod level_link;
mod levels;
mod loot;
pub mod native_items;
pub mod native_load;
pub mod native_starter;
pub mod native_write;
mod new_character;
mod old_save;
pub use old_save::legacy_roster_header;
mod ordinary_act;
mod carried_items;
pub(crate) mod live_host;
pub mod live_world;
mod ordinary_walk;
mod overhead;
mod owner_vitals;
mod paired_encounter;
mod paired_ground_item;
mod paired_trade;
mod party;
pub(crate) mod party_automap;
mod peer_visibility;
mod persistence;
#[cfg(test)]
mod placement_tests;
mod player_emote;
mod quest_bootstrap;
mod quest_timers;
mod restored_shrine;
mod room_egress;
mod room_latch;
mod room_resident;
mod roster;
mod save_gate;
mod save_file;
mod saved_stats;
mod shared_frame;
mod timed_door;
mod skill_catalog_bin;
mod stat_cost_bin;
mod strength_allocation;
mod v96_storage;
mod walk_rooms;
mod waypoint;

mod quest_prompt;

use act_timer::ActTimerTransition;
pub(crate) use act_timer::PreparedActTransitionSpec;
use bootstrap::{
    ATTACK, CharacterBootstrap, OwnerAlignment, OwnerAlignmentMetadata, PLAYER_UNIT_TYPE,
};
pub(crate) use companion::PreparedCompanionSpec;
pub(crate) use egress_client::LAST_SENT_STAT;
use companion::{PreparedCompanion, PreparedCompanionAdmission};
use coordinate_movement::CoordinateMovement;
use encounter::{Encounter, EncounterCommand, EncounterConfig, OwnerStrikeConfig};
use hotkeys::{HotkeyImage, Hotkeys};
use inventory::{InventoryMove, OwnerInventory};
use level_link::PreparedLevelLink;
pub(crate) use level_link::PreparedLevelLinkSpec;
use levels::{LevelTable, StartingTown};
use loot::{AuthoredLoot, AuthoredLootSpec, AuthoredLootTemplate, SCALAR_BAG_GRID, SavedItemIds};
use owner_vitals::{
    IdleOwnerStatus, OwnerLifeRecurrence, OwnerVitals, PreparedOwnerLifeRecurrence,
};
use peer_visibility::{PeerSnapshot, PeerVisibility};
use persistence::{
    CharacterSnapshot, InventorySnapshotAppend, InventorySnapshotEdits, prepare_inventory_draft,
    prepared_snapshot_base,
};
use quest_bootstrap::QuestGame;
use room_egress::{RoomDelta, RoomEgress, RoomReply};
use room_latch::{LatchViewer, RoomLatch};
use saved_stats::SavedStatSchema;
pub(crate) use saved_stats::SavedStats;
use stat_cost_bin::{EXPERIENCE_STAT, GOLD_STAT};
use strength_allocation::StrengthAllocation;
use waypoint::{OwnerWaypoint, PreparedWaypoint};

const EXPANSION_STATUS: u8 = 0x20;
const LADDER_STATUS: u8 = 0x40;
const HARDCORE_STATUS: u8 = 0x04;
const DEAD_STATUS: u8 = 0x08;
const NEW_CHARACTER_STATUS: u8 = 0x01;
const MAX_CLASSIC_CLASS_ID: u8 = 4;
const MAX_EXPANSION_CLASS_ID: u8 = 6;
const NORMAL_DIFFICULTY: u8 = 0;
// The disk reader and writer share an 8192-byte save window.
const LOCAL_SAVE_LIMIT: usize = 0x2000;
const INTRINSIC_SKILL_OWNER: u32 = u32::MAX;
const SELECT_LEFT_HAND: u16 = 0x8000;
const SELECT_RIGHT_HAND: u16 = 0;
// Skill selection leaves this internal alternate attack unchanged.
const LEFT_HAND_SWING: u16 = 5;
const MAX_SAVED_SKILL_ID: u16 = 0x0fff;
const STRENGTH_STAT: u8 = 0;
const OWNER_LIFE_STAT: u8 = 6;
const LIFE_POINT_Q8: u32 = 1 << 8;
pub(crate) const EQUIPPED_ROOT_RECURRENCE_CONFLICT: &str =
    "--prepared-owner-life-recurrence cannot be combined with --prepared-equipped-root";
pub(crate) const PRIMARY_CHARACTER: PeerIdentity = PeerIdentity(1);
pub(crate) const SECONDARY_CHARACTER: PeerIdentity = PeerIdentity(2);
// The shared host admits this many application replies per recipient per frame.
const MAX_PAIRED_FRAME_REPLIES: usize = 128;

/// A local admission probe backed by the identity in an existing save.
pub struct CharacterAdmission {
    quest_game: QuestGame,
    slot: CharacterSlot,
    // Initialization clears the fresh header flag before this admission is loaded.
    initialized_from_template: bool,
    validation: Arc<CharacterValidation>,
    difficulty: u8,
    realm_ladder: Option<bool>,
    snapshot: Option<CharacterSnapshot>,
    owner_room: Option<PreparedOwnerRoom>,
    ordinary_act: Option<ordinary_act::ActOneBootstrap>,
    target_reward: Option<TargetReward>,
    prepared_objects: Vec<hosted_world::PreparedObjectSpec>,
    /// The game started by the current connection's load.
    hosted_world: Option<hosted_world::HostedWorld>,
    /// Hosted world output not yet written. It joins the owner's queued frame output, so a
    /// frame's packets share one queue group and nothing precedes LoadComplete.
    hosted_output: Vec<ServerMessage>,
    /// `--egress-frames`: run the in-game output through the egress game, with the class
    /// `ManaRegen` value when CharStats.txt has a numeric one.
    egress_frames: Option<Option<u8>>,
    /// Authored post-kill quest states whose timers the egress game fires.
    quest_timers: quest_timers::QuestTimerFixture,
    /// The realm owner's player item list on the item area.
    carried: Option<carried_items::CarriedItems>,
    /// `serve-realm --live-world`: the live world's state of this character for the next save.
    live_save: Option<live_world::LiveSave>,
    /// `--open-host` keeps LAN and open Battle.net saves in memory for 0x6C uploads and 0xB3
    /// downloads.
    open_host: bool,
}

pub(crate) enum PreparedPresetVariant {
    Explicit(usize),
    /// An authored starting seed supplied independently of the prepared act.
    Seeded(AuthoredPresetStartSeed),
}

pub(crate) struct PreparedRoomSpec {
    pub(crate) variant: PreparedPresetVariant,
    /// Half-open source tile ranges in X, Y order.
    pub(crate) crop: [Range<usize>; 2],
    pub(crate) tile_origin: [i32; 2],
    /// Entry in world subtiles.
    pub(crate) entry: [i64; 2],
    pub(crate) blocking_mask: u8,
    pub(crate) act: Option<PreparedActSpec>,
    /// The caller declares this checked room the entire authored neighborhood.
    pub(crate) single_room_neighborhood: bool,
    pub(crate) encounter: Option<PreparedEncounterSpec>,
}

impl PreparedRoomSpec {
    fn validate_act_configuration(&self, complete_neighborhood: bool) -> io::Result<()> {
        if complete_neighborhood && self.act.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared neighborhood requires a prepared act",
            ));
        }
        if let Some(act) = &self.act {
            act.validate()?;
        }
        Ok(())
    }
}

struct PreparedRoomLayout<'a> {
    spec: PreparedRoomSpec,
    /// An explicitly complete arrangement of room rectangles relative to the crop.
    partition: Option<&'a [[Range<usize>; 2]]>,
}

/// Authored initial game seeds and the selected act's environment snapshot.
#[derive(Clone, Copy)]
pub(crate) struct PreparedActSpec {
    pub(crate) map_seed: u32,
    pub(crate) object_seed: u32,
    pub(crate) environment_cycle: i32,
    pub(crate) environment_ticks: i32,
    pub(crate) eclipse: bool,
}

impl PreparedActSpec {
    fn validate(&self) -> io::Result<()> {
        act_timer::validate_timer_fields(
            self.environment_cycle,
            self.environment_ticks,
            "prepared act",
        )
    }

    fn timer(self) -> s2c::ActTimer {
        s2c::ActTimer {
            index: self.environment_cycle,
            ticks: self.environment_ticks,
            eclipse: u8::from(self.eclipse),
        }
    }
}

pub struct RealmSaveImage {
    hotkeys: hotkeys::HotkeyImage,
    writer: Option<persistence::NativeSaveWriter>,
    /// The player created at load has a body before the realm has cached one.
    created_save: Option<Vec<u8>>,
}

impl RealmSaveImage {
    #[cfg(test)]
    pub(crate) fn seal_against(
        &self,
        baseline: &[u8],
        captured_at: SystemTime,
    ) -> io::Result<Option<Vec<u8>>> {
        let checksum = save_gate::normalized_crc(baseline);
        Ok(self
            .seal_with_checksum(baseline, checksum, captured_at)?
            .map(|(bytes, _)| bytes))
    }

    /// Use the initialized player until the first full snapshot reaches the cache.
    /// The unchanged-save check always compares against the actual cached bytes.
    pub fn seal_with_checksum(
        &self,
        baseline: &[u8],
        cached_checksum: u32,
        captured_at: SystemTime,
    ) -> io::Result<Option<(Vec<u8>, u32)>> {
        // The first checkpoint still compares against the imported image. Only
        // the writer needs its version-96 layout, including for a fresh header.
        let upgraded = self.writer.as_ref()
            .and_then(|writer| writer.upgrade_realm_base(baseline))
            .transpose()?;
        let draft = upgraded.as_deref().unwrap_or(baseline);
        let draft = if let Some(created) = &self.created_save
            && draft.len() == HEADER_LEN
        {
            let header = SaveHeader::parse(draft)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if header.status & NEW_CHARACTER_STATUS == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "missing realm save body",
                ));
            }
            created.as_slice()
        } else {
            draft
        };
        let candidate =
            persistence::realm_candidate_at(draft, &self.hotkeys, captured_at, self.writer.as_ref())?;
        Ok(
            match save_gate::decide(cached_checksum, baseline, &candidate) {
                save_gate::GateDecision::Unchanged => None,
                save_gate::GateDecision::Deliver { checksum } => Some((candidate, checksum)),
            },
        )
    }

    /// Cached hash of the fully delivered save.
    pub fn loaded_checksum(bytes: &[u8]) -> u32 {
        save_gate::normalized_crc(bytes)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_fixture_records(records: [u8; 64]) -> Self {
        Self {
            hotkeys: records,
            writer: None,
            created_save: None,
        }
    }
}

/// Two independent admission sequences sharing a host and validation tables.
pub struct PairedCharacterAdmission {
    quest_game: QuestGame,
    slots: [CharacterSlot; 2],
    validation: Arc<CharacterValidation>,
    owner_rooms: Option<[PreparedOwnerRoom; 2]>,
    // Both seats share the game's item-unit ID namespace.
    saved_item_ids: SavedItemIds,
    companion: Option<PreparedCompanionAdmission>,
    room_visibility_limit: Option<usize>,
    act_timer: Option<ActTimerTransition>,
    visibility: PeerVisibility,
    walk_rooms: Option<walk_rooms::WalkRooms>,
    roster: roster::Roster,
    party: party::Party,
    party_automap: party_automap::PartyAutomap,
    /// Gold trade between the two owners.
    trade: paired_trade::PairedTrade,
    overhead: overhead::Overhead,
    public_chat: Option<(u32, Vec<(Peer, s2c::Chat)>)>,
    shared_encounter: Option<PairedEncounter>,
    room_latch: Option<RoomLatch>,
    ground_item: Option<paired_ground_item::PairedGroundItem>,
    /// `--persist`: each seat rewrites its own save in place at every save trigger.
    persisted: [Option<CharacterSnapshot>; 2],
    /// Game frame used to schedule periodic saves.
    game_frame: u32,
    /// `--egress-frames`: each seat's class `ManaRegen`, and the in-game output runs through
    /// the host's egress game.
    egress_frames: Option<[Option<u8>; 2]>,
    /// Hold each survivor's RemoveUnit until its 0x5C roster row announces the departure.
    departure_removals: Vec<PeerReply>,
}

struct CharacterSave {
    name: Vec<u8>,
    class_id: u8,
    level: u8,
    status: u8,
    progression: u8,
    selected_skills: [SavedSkillSelection; 4],
    bytes: Vec<u8>,
}

/// A zero write removes the key from the restored base stats.
fn admitted_stat(stats: &SavedStats, id: u32) -> i32 {
    stats
        .base_entries()
        .find(|entry| entry.id == id && entry.layer == 0)
        .map_or(0, |entry| entry.value)
}

/// Saved base stats past stash gold, which the classic character fields do not cover.
fn admitted_saved_stats(stats: &SavedStats) -> Vec<(u32, i32)> {
    stats
        .base_entries()
        .filter(|entry| entry.id > save_file::STAT_GOLD_BANK && entry.layer == 0)
        .map(|entry| (entry.id, entry.value))
        .collect()
}

struct CharacterSlot {
    save: CharacterSave,
    bootstrap: CharacterBootstrap,
    backpack_grid: Option<[u8; 2]>,
    player: Option<UnplacedPlayer>,
    /// This session created the character from a fresh header.
    created: bool,
}

#[derive(Clone, Copy, Default)]
struct IntrinsicSkills {
    left: Option<u16>,
    right: Option<u16>,
}

struct PairedOwnerLoad<'a> {
    party_automap: &'a party_automap::PartyAutomap,
    retain_door_cursor: bool,
    act_timer: Option<&'a s2c::ActTimer>,
    ids: &'a mut SavedItemIds,
    sibling: Option<&'a OwnerInventory>,
    reserved_item: Option<u32>,
}

struct UnplacedPlayer {
    unit_id: NonZeroU32,
    // Configured pairs reuse seat numbers across connection generations. The
    // single application and each realm attachment already have one owner.
    peer: Option<Peer>,
    base_skills: Vec<s2c::SkillLevel>,
    bindings: Hotkeys,
    intrinsic_skills: Option<IntrinsicSkills>,
    roster_level: Option<u16>,
    // Admission snapshot, including equipment when its contribution is known.
    life_percent: Option<i32>,
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "retained for the ordinary owner inventory consumer")
    )]
    saved_backpack: Option<Vec<SavedItemRecord>>,
    quest_records: v96_storage::QuestRecords,
    /// Insert initial vitals after the player-data 0x23 replay and before act and room packets.
    load_priming_at: Option<usize>,
}

impl UnplacedPlayer {
    fn has_selectable_intrinsic_skill(&self, skill: u16) -> bool {
        skill <= MAX_SAVED_SKILL_ID
            && skill != LEFT_HAND_SWING
            && self
                .base_skills
                .iter()
                .any(|entry| entry.skill == skill && entry.level != 0)
    }

    fn intrinsic_skill_packet(&self, left: bool, skill: u16) -> ServerMessage {
        ServerMessage::SetSkill(s2c::SetSkill {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id: self.unit_id.get(),
            hand: u8::from(left),
            skill,
            owner_id: INTRINSIC_SKILL_OWNER,
        })
    }

    fn select_intrinsic_skills(
        &mut self,
        commands: &[ClientMessage],
        replies: &mut Vec<ServerMessage>,
    ) {
        let Some(mut selections) = self.intrinsic_skills else {
            return;
        };
        let mut budget = QueuedMessageBudget::default();
        if budget.try_append(replies.iter()).is_err() {
            return;
        }

        for command in commands {
            let ClientMessage::SelectSkill(request) = command else {
                continue;
            };
            let left = match request.hand {
                SELECT_LEFT_HAND => true,
                SELECT_RIGHT_HAND => false,
                _ => continue,
            };
            if request.source != INTRINSIC_SKILL_OWNER
                || !self.has_selectable_intrinsic_skill(request.skill)
            {
                continue;
            }
            let confirmation = self.intrinsic_skill_packet(left, request.skill);
            if budget.try_append([&confirmation]).is_ok() {
                let selected = if left {
                    &mut selections.left
                } else {
                    &mut selections.right
                };
                *selected = Some(request.skill);
                replies.push(confirmation);
            }
        }
        self.intrinsic_skills = Some(selections);
    }

    fn assignment(&self, save: &CharacterSave) -> s2c::CreatePlayer {
        s2c::CreatePlayer {
            unit_id: self.unit_id.get(),
            class_id: save.class_id,
            name: save.name.clone(),
            x: 0,
            y: 0,
        }
    }
}

struct PreparedRoom {
    level_id: u16,
    preset: ValidatedLevelPreset,
    collision: PresetCollisionGrid,
    topology: PreparedRoomTopology,
    blocking_mask: u8,
    act: Option<PreparedActSpec>,
    single_room_neighborhood: bool,
}

struct PreparedOwnerRoom {
    generated_floor: Option<generated_floor::GeneratedSeat>,
    ordinary_walk: Option<ordinary_walk::OrdinarySeat>,
    prepared: Arc<PreparedRoom>,
    level_link: Option<PreparedLevelLink>,
    entry: [i64; 2],
    // Absent coverage stays unknown even when the prepared room is active.
    complete_neighborhood: bool,
    active_room: Option<RoomIdentity>,
    occupant: Option<PlacedOwner>,
    player_emotes_enabled: bool,
    idle_status_delay: Option<NonZeroU64>,
    life_recurrence: Option<PreparedOwnerLifeRecurrence>,
    idle_experience: Option<PreparedIdleExperience>,
    waypoint: Option<PreparedWaypoint>,
    prepared_equipped_root: bool,
    strength_allocation_enabled: bool,
    owner_life_from_save: bool,
    owner_alignment: Option<OwnerAlignmentMetadata>,
    encounter_spec: Option<PreparedOwnerEncounter>,
    target_loot: Option<TargetLoot>,
    saved_item_ids: SavedItemIds,
}

#[derive(Clone, Copy)]
struct RoomPlacement {
    room: RoomIdentity,
    position: [u16; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ResidentWalkTarget {
    unit_id: NonZeroU32,
    publication: u64,
}

#[derive(Clone, Copy)]
struct ResidentWalkView {
    target: ResidentWalkTarget,
    placement: RoomPlacement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnerMovementMode {
    // Settled route, including the town's idle mode.
    Neutral,
    Walk,
    Run,
    TownWalk,
}

enum OwnerMovementInput {
    Walk(ReadyOwnerWalk),
    Run(Position),
    StartRunning,
    StopRunning,
}

struct PlacedOwner {
    unit_id: NonZeroU32,
    pending_player_emote: Option<u16>,
    peer: Option<Peer>,
    // Presence is the active state, including when its table row suppresses sending.
    owner_alignment: Option<OwnerAlignment>,
    placement: RoomPlacement,
    saved_intro2: [u8; 8],
    // Neighborhood last queued for this owner generation, starting with its bootstrap.
    revealed_center: RoomIdentity,
    coordinate_movement: CoordinateMovement,
    ordinary_walk: Option<ordinary_walk::WalkCursor>,
    movement_mode: OwnerMovementMode,
    town_stamina_q8: Option<u32>,
    walk_destination: Option<[u16; 2]>,
    /// The last walk destination starts at zero and persists after arrival.
    path_sp1: [u16; 2],
    walk_target: Option<ResidentWalkTarget>,
    target_walk_step: Option<(u32, ResidentWalkTarget)>,
    saved_items: Option<SavedPlayerItems>,
    inventory: Option<OwnerInventory>,
    vitals: Option<OwnerVitals>,
    life_recurrence: Option<OwnerLifeRecurrence>,
    idle_status: Option<IdleOwnerStatus>,
    idle_experience: Option<IdleOwnerExperience>,
    pending_saved_experience: Option<NonZeroU32>,
    strength_allocation: Option<StrengthAllocation>,
    overhead: overhead::ScalarOverhead,
    waypoint: Option<OwnerWaypoint>,
    encounter: Option<OwnerEncounter>,
}

#[derive(Clone, Copy)]
pub(crate) struct PreparedWaypointSpec {
    pub(crate) position: [i32; 2],
    pub(crate) unit_id: NonZeroU32,
    pub(crate) class_id: u16,
    pub(crate) reach: NonZeroU32,
}

#[derive(Clone, Copy)]
pub(crate) struct PreparedEncounterSpec {
    pub(crate) actor_position: [i32; 2],
    pub(crate) actor_health: NonZeroU32,
    pub(crate) initial_target_life_q8: NonZeroU16,
    pub(crate) first_action_delay: NonZeroU64,
    pub(crate) action_period: NonZeroU64,
    pub(crate) action_radius: u32,
    pub(crate) seed: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct PreparedEncounterTargetSpec {
    pub(crate) unit_id: NonZeroU32,
    pub(crate) class_id: u16,
    pub(crate) strike_damage: NonZeroU32,
    pub(crate) strike_radius: u32,
    pub(crate) strike_recovery: NonZeroU64,
}

/// One authored actor move due this many frames after the paired owner binds.
#[derive(Clone, Copy)]
pub(crate) struct PreparedActorStepSpec {
    pub(crate) frame: NonZeroU64,
    pub(crate) destination: [i32; 2],
}

#[derive(Clone, Copy)]
struct PreparedActorStep {
    frame: NonZeroU64,
    destination: [u16; 2],
}

impl PreparedActorStep {
    fn prepare(
        spec: PreparedActorStepSpec,
        [from_x, from_y]: [u16; 2],
        room: RoomIdentity,
        topology: &PreparedRoomTopology,
    ) -> io::Result<Self> {
        let wire_error = |_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared actor step destination coordinates must fit u16",
            )
        };
        let [x, y] = spec.destination.map(u16::try_from);
        let [x, y] = [x.map_err(wire_error)?, y.map_err(wire_error)?];
        let displacement = (from_x.abs_diff(x), from_y.abs_diff(y));
        if !matches!(displacement, (1, 0) | (0, 1))
            || topology.room_at([i64::from(x), i64::from(y)]) != Some(room)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared actor step must move one cardinal subtile in the actor's room",
            ));
        }
        Ok(Self {
            frame: spec.frame,
            destination: [x, y],
        })
    }
}

/// Opt-in recurring cardinal attempts for the authored paired target.
#[derive(Clone, Copy)]
pub(crate) struct PreparedActorPatrolSpec {
    pub(crate) first_delay: NonZeroU64,
    pub(crate) period: NonZeroU64,
    pub(crate) seed: u64,
}

/// One authored queued cast cue due this many frames after the paired owner binds.
#[derive(Clone, Copy)]
pub(crate) struct PreparedActorCueSpec {
    pub(crate) frame: NonZeroU64,
    pub(crate) skill: u16,
    pub(crate) level: u8,
    pub(crate) marker_position: [i32; 2],
    pub(crate) marker_unit_id: NonZeroU32,
    pub(crate) marker_class_id: u16,
    pub(crate) marker_hold_after_cue: Option<NonZeroU64>,
}

#[derive(Clone, Copy)]
struct PreparedActorCue {
    frame: NonZeroU64,
    skill: u16,
    level: u8,
    marker: RoomPlacement,
    marker_unit_id: NonZeroU32,
    marker_class_id: u16,
    marker_hold_after_cue: Option<NonZeroU64>,
}

impl PreparedActorCue {
    fn prepare(
        prepared: &PreparedRoom,
        spec: PreparedActorCueSpec,
        caster_unit_id: NonZeroU32,
    ) -> io::Result<Self> {
        if spec.marker_unit_id == caster_unit_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared actor cue marker GUID must differ from the caster",
            ));
        }
        let marker = prepared
            .clear_room_placement(spec.marker_position)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared actor cue marker must be on a clear wire-representable point in the prepared rooms",
                )
            })?;
        Ok(Self {
            frame: spec.frame,
            skill: spec.skill,
            level: spec.level,
            marker,
            marker_unit_id: spec.marker_unit_id,
            marker_class_id: spec.marker_class_id,
            marker_hold_after_cue: spec.marker_hold_after_cue,
        })
    }
}

/// A stationary room resident with a viewer-bound display lifetime.
#[derive(Clone, Copy)]
pub(crate) struct PreparedResidentSpec {
    pub(crate) position: [i32; 2],
    pub(crate) unit_id: NonZeroU32,
    pub(crate) class_id: u16,
    pub(crate) lifetime: NonZeroU64,
    pub(crate) timed_state: Option<PreparedResidentStateSpec>,
    pub(crate) state_stat: Option<PreparedResidentStateStatSpec>,
    pub(crate) prompt: Option<PreparedResidentPromptSpec>,
}

/// One authored prompt within a stationary resident's accepted-frame lease.
#[derive(Clone, Copy)]
pub(crate) struct PreparedResidentPromptSpec {
    pub(crate) after: NonZeroU64,
    pub(crate) radius: u16,
}

/// A statless state within the resident's current accepted-frame lease.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PreparedResidentStateSpec {
    pub(crate) state: u8,
    pub(crate) activate_after: NonZeroU64,
    pub(crate) duration: NonZeroU64,
}

impl PreparedResidentStateSpec {
    pub(crate) fn validate(self) -> io::Result<()> {
        if self.state == u8::MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident state ID 255 is reserved",
            ));
        }
        Ok(())
    }
}

/// One authored stat projected with an existing timed state.
#[derive(Clone, Copy)]
pub(crate) struct PreparedResidentStateStatSpec {
    pub(crate) stat: u16,
    pub(crate) param: u32,
    pub(crate) value: i64,
}

impl PreparedResidentStateStatSpec {
    pub(crate) fn validate(self) -> io::Result<()> {
        if self.stat >= 0x1ff {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident state stat ID must be below 511",
            ));
        }
        Ok(())
    }

    fn prepare(
        self,
        stat_cost: &Table,
        unit_id: NonZeroU32,
        state: u8,
    ) -> io::Result<PreparedResidentStateStatPackets> {
        self.validate()?;
        let width = bootstrap::state_stat_send_width(stat_cost, self.stat).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "prepared resident state stat {} has no usable send width",
                    self.stat
                ),
            )
        })?;
        let value = if !width.signed && width.bits == 32 {
            // StateStat preserves the raw bits of a full-width unsigned value.
            u32::try_from(self.value).map(|bits| bits as i32)
        } else {
            i32::try_from(self.value)
        }
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "prepared resident state stat {} value exceeds its send range",
                    self.stat
                ),
            )
        })?;
        let stat = StateStat {
            stat: self.stat,
            param: self.param,
            value,
        };
        let encode = |message: StateMessage| {
            message
                .to_server_message(|id| (id == stat.stat).then_some(width))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
        };
        let unit_id = unit_id.get();
        Ok(PreparedResidentStateStatPackets {
            activation: encode(StateMessage::Set {
                unit_type: UNIT_MONSTER,
                unit_id,
                state,
                stats: vec![stat],
            })?,
            snapshot: encode(StateMessage::All {
                unit_type: UNIT_MONSTER,
                unit_id,
                states: vec![(state, Some(vec![stat]))],
            })?,
        })
    }
}

/// One scripted object that opens its collision point on an accepted frame.
pub(crate) struct PreparedRoomLatchSpec {
    pub(crate) position: [u16; 2],
    pub(crate) unit_id: NonZeroU32,
    pub(crate) class_id: u16,
    pub(crate) open_after: NonZeroU64,
    pub(crate) animation_frames: u64,
}

pub(crate) enum PreparedPairedEncounter {
    OwnerBound {
        target: PreparedEncounterTargetSpec,
        actor_step: Option<PreparedActorStepSpec>,
        actor_cue: Option<PreparedActorCueSpec>,
    },
    OwnerBoundPatrol {
        target: PreparedEncounterTargetSpec,
        patrol: PreparedActorPatrolSpec,
        actor_cue: Option<PreparedActorCueSpec>,
    },
    Resident(PreparedResidentSpec),
}

enum PairedEncounter {
    OwnerBound(paired_encounter::PairedEncounter),
    Resident(PairedRoomResident),
    TimedDoor(timed_door::TimedDoor),
    RestoredShrine(restored_shrine::RestoredShrine),
}

/// An authored absolute replacement in the saved stat's packed representation.
#[derive(Clone, Copy)]
pub(crate) struct PreparedEncounterRewardSpec {
    pub(crate) stat_id: u32,
    pub(crate) packed_value: u32,
}

impl PreparedEncounterRewardSpec {
    fn prepare(self, bytes: &[u8], schema: &SavedStatSchema) -> io::Result<TargetReward> {
        // The replacement codec stops at the stat terminator. JoinAct checks the skills.
        let mut scratch = bytes.to_vec();
        let changed =
            replace_parameterless_stat(&mut scratch, self.stat_id, self.packed_value, |id| {
                schema.widths(id)
            })
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("prepared target reward: {error}"),
                )
            })?;
        let live = if changed {
            self.live_packet(bytes, schema)
        } else {
            None
        };
        Ok(TargetReward::Awaiting { spec: self, live })
    }

    fn live_packet(self, bytes: &[u8], schema: &SavedStatSchema) -> Option<ServerMessage> {
        let value = self.packed_value;
        if self.stat_id == u32::from(STRENGTH_STAT) {
            return schema
                .can_project_authored_strength()
                .then(|| authored_reward_attribute(STRENGTH_STAT, value));
        }
        if value > i32::MAX as u32 || !schema.can_project_authored_gold_or_experience(self.stat_id)
        {
            return None;
        }
        let packet = match self.stat_id {
            GOLD_STAT if value >= u32::from(u8::MAX) => {
                authored_reward_attribute(GOLD_STAT as u8, value)
            }
            // The 0x1C amount carries the absolute experience total.
            EXPERIENCE_STAT if value >= u32::from(u16::MAX) => {
                ServerMessage::AddExpDword(s2c::AddExpDword { amount: value })
            }
            _ => return None,
        };
        // The replacement preflight proved a unique parameterless record.
        // Keep admission responsible for refusing a malformed skills section.
        let sections = CountedCharacterSections::parse(bytes, |id| schema.widths(id)).ok()?;
        sections
            .stats
            .iter()
            .any(|stat| stat.id == self.stat_id && stat.param == 0 && stat.value == 0)
            .then_some(packet)
    }
}

enum TargetReward {
    Awaiting {
        spec: PreparedEncounterRewardSpec,
        live: Option<ServerMessage>,
    },
    Earned(PreparedEncounterRewardSpec),
    Published,
}

impl TargetReward {
    fn earn(&mut self, packets: &mut Vec<ServerMessage>) {
        if let Self::Awaiting { spec, live } = self {
            let update = live.take();
            *self = Self::Earned(*spec);
            packets.extend(update);
        }
    }
}

struct PreparedIdleExperience {
    frames: NonZeroU64,
    total: Option<u32>,
}

impl PreparedIdleExperience {
    fn attach(&self) -> Option<IdleOwnerExperience> {
        Some(IdleOwnerExperience {
            remaining: Some(self.frames),
            total: self.total?,
        })
    }
}

/// The authoritative authored grant for a single owner placement.
struct IdleOwnerExperience {
    remaining: Option<NonZeroU64>,
    total: u32,
}

impl IdleOwnerExperience {
    fn advance(&mut self, queue: impl FnOnce(ServerMessage) -> bool) {
        let Some(remaining) = self.remaining else {
            return;
        };
        let next = NonZeroU64::new(remaining.get() - 1);
        // Keep a due grant pending if the owner queue cannot accept it this frame.
        if next.is_some()
            || queue(ServerMessage::AddExpDword(s2c::AddExpDword {
                amount: self.total,
            }))
        {
            self.remaining = next;
        }
    }

    fn earned_total(&self) -> Option<u32> {
        self.remaining.is_none().then_some(self.total)
    }
}

fn authored_reward_attribute(stat: u8, value: u32) -> ServerMessage {
    if value < u32::from(u8::MAX) {
        ServerMessage::StatByte(s2c::StatByte {
            stat,
            value: value as u8,
        })
    } else if value < u32::from(u16::MAX) {
        ServerMessage::StatWord(s2c::StatWord {
            stat,
            value: value as u16,
        })
    } else {
        ServerMessage::StatDword(s2c::StatDword {
            stat,
            value: i32::from_le_bytes(value.to_le_bytes()),
        })
    }
}

/// One ordinary compact item for the explicit authored target.
#[derive(Clone, Copy)]
pub(crate) struct PreparedEncounterLootSpec {
    pub(crate) item_id: NonZeroU32,
    pub(crate) code: [u8; 4],
    pub(crate) format: u16,
    pub(crate) component: u8,
    pub(crate) reach: u32,
    pub(crate) bag_at: [u8; 2],
    pub(crate) lifetime: Option<NonZeroU64>,
}

impl PreparedEncounterLootSpec {
    fn at(self, drop_at: [u16; 2]) -> AuthoredLootSpec {
        AuthoredLootSpec {
            item_id: self.item_id,
            code: ItemCode(self.code),
            format: self.format,
            component: self.component,
            drop_at,
            reach: self.reach,
            bag_at: self.bag_at,
            lifetime: self.lifetime,
        }
    }
}

struct PreparedTargetOptions {
    target: PreparedEncounterTargetSpec,
    reward: Option<PreparedEncounterRewardSpec>,
    loot: Option<PreparedEncounterLootSpec>,
}

enum TargetLoot {
    Awaiting {
        template: AuthoredLootTemplate,
        footprint: ItemInventoryFootprint,
    },
    Settled,
}

struct OwnerLoot {
    state: AuthoredLoot,
    footprint: ItemInventoryFootprint,
    ground: ground_sweep::ScalarGroundSweep,
}

impl OwnerLoot {
    fn link_ground(&mut self, room: RoomIdentity) {
        let deadline = self.state.sweep_deadline();
        self.ground.drop_item(room, self.state.item_id(), deadline);
    }
}

#[derive(Clone, Copy)]
struct PreparedOwnerEncounter {
    spec: PreparedEncounterSpec,
    target: Option<PreparedEncounterTarget>,
}

impl PreparedOwnerEncounter {
    fn prepare(
        room: &PreparedOwnerRoom,
        spec: PreparedEncounterSpec,
        target: Option<PreparedEncounterTargetSpec>,
    ) -> io::Result<Self> {
        if room.occupant.is_some() {
            return Err(io::Error::other(
                "authored encounter must be configured before admission",
            ));
        }

        let actor_position = spec.actor_position.map(i64::from);
        let actor_room = room.prepared.topology.room_at(actor_position);
        let clear = room
            .prepared
            .collision
            .mask_at_world_subtile(actor_position)
            .is_some_and(|mask| mask & room.prepared.blocking_mask == 0);
        if actor_room.is_none()
            || actor_room != room.prepared.topology.room_at(room.entry)
            || !clear
        {
            return Err(io::Error::other(
                "authored encounter actor must be on a clear point in the entry room",
            ));
        }

        // Local frames start at one, and owner updates require an earlier LoadComplete.
        let earliest_owner_frame = 2_u64;
        earliest_owner_frame
            .checked_add(spec.first_action_delay.get())
            .and_then(|first_action| first_action.checked_add(spec.action_period.get()))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "authored encounter first action and rearm exceed the frame range",
                )
            })?;
        let target = target
            .map(|target| PreparedEncounterTarget::new(target, spec.actor_position))
            .transpose()?;
        Ok(Self { spec, target })
    }
}

#[derive(Clone, Copy)]
struct PreparedEncounterTarget {
    spec: PreparedEncounterTargetSpec,
    position: [u16; 2],
}

impl PreparedEncounterTarget {
    fn new(spec: PreparedEncounterTargetSpec, [x, y]: [i32; 2]) -> io::Result<Self> {
        let wire_coordinate = |coordinate| {
            u16::try_from(coordinate).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared encounter target coordinates must fit u16",
                )
            })
        };
        let position = [wire_coordinate(x)?, wire_coordinate(y)?];
        Ok(Self { spec, position })
    }

    fn strike_config(self) -> OwnerStrikeConfig {
        OwnerStrikeConfig {
            damage: self.spec.strike_damage,
            radius: self.spec.strike_radius,
            recovery: self.spec.strike_recovery,
        }
    }

    fn matches_cast(self, message: &ClientMessage) -> bool {
        matches!(
            message,
            ClientMessage::Cast(CastCommand {
                hand: CastHand::Left,
                repeat: CastRepeat::Press,
                stand: false,
                target: CastTarget::Unit { unit_type, unit_id },
            }) if *unit_type == u32::from(UNIT_MONSTER) && *unit_id == self.spec.unit_id.get()
        )
    }

    fn assign(self, life: Life128) -> ServerMessage {
        assign_prepared_npc_with_life(self.spec.unit_id, self.spec.class_id, self.position, life)
    }

    fn defeat(self) -> ServerMessage {
        let [x, y] = self.position;
        ServerMessage::NpcState(s2c::NpcState {
            unit_id: self.spec.unit_id.get(),
            message: 9, // Untargeted DEAD action.
            x,
            y,
            life: 40, // Authored stationary facing. DEAD carries direction in this byte.
            hit_class: 0,
        })
    }

    fn withdraw(self) -> ServerMessage {
        ServerMessage::RemoveUnit(prepared_npc_removal(self.spec.unit_id))
    }
}

fn assign_prepared_npc(unit_id: NonZeroU32, class_id: u16, position: [u16; 2]) -> ServerMessage {
    assign_prepared_npc_with_life(unit_id, class_id, position, Life128(128))
}

fn assign_prepared_npc_with_life(
    unit_id: NonZeroU32,
    class_id: u16,
    [x, y]: [u16; 2],
    Life128(life): Life128,
) -> ServerMessage {
    ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: unit_id.get(),
        class_id,
        x,
        y,
        life,
        // Four mode bits followed by clear component, unique, owner and stat flags.
        bits: vec![mode::NEUTRAL],
    })
}

fn prepared_npc_removal(unit_id: NonZeroU32) -> s2c::RemoveUnit {
    s2c::RemoveUnit {
        unit_type: UNIT_MONSTER,
        unit_id: unit_id.get(),
    }
}

struct PreparedResidentStateStatPackets {
    activation: ServerMessage,
    snapshot: ServerMessage,
}

struct PairedRoomResident {
    resident: room_resident::RoomResident,
    class_id: u16,
    position: [u16; 2],
    state_stat: Option<PreparedResidentStateStatPackets>,
    prompt_radius: Option<u16>,
    quest_prompt: Option<quest_prompt::QuestPrompt>,
    interaction: Option<PreparedResidentInteraction>,
    position_on_clear: Option<ResidentClearPositionCue>,
}

struct PreparedResidentInteraction {
    radius: u16,
    requests: [Option<(Peer, u64)>; 2],
}

#[derive(Default)]
struct ResidentClearPositionCue {
    input_free: bool,
    armed: Option<(Peer, Peer, u8)>,
    pending: Option<(u32, ResidentClearPosition)>,
}

impl ResidentClearPositionCue {
    fn observe_primary(
        &mut self,
        frame: u32,
        observation: room_resident::ResidentObservation,
        sibling: Option<PeerSnapshot<'_>>,
        mutually_visible: bool,
    ) {
        use room_resident::ResidentChange;

        match observation.change {
            ResidentChange::StateOn(state) => {
                self.armed = sibling.map(|sibling| (observation.peer, sibling.peer, state));
            }
            ResidentChange::StateOff(state) => {
                let armed = self.armed.take();
                if self.input_free
                    && mutually_visible
                    && let Some(sibling) = sibling
                    && armed == Some((observation.peer, sibling.peer, state))
                {
                    self.pending = Some((
                        frame,
                        ResidentClearPosition {
                            recipient: observation.peer,
                            sibling: sibling.peer,
                            clear: s2c::EndState {
                                unit_type: UNIT_MONSTER,
                                unit_id: observation.resident.unit_id.get(),
                                state,
                            },
                            position: UnitUpdate {
                                unit_type: PLAYER_UNIT_TYPE,
                                unit_id: sibling.unit_id.get(),
                                position: sibling.position,
                            },
                        },
                    ));
                }
            }
            ResidentChange::Withdraw | ResidentChange::Expire => self.armed = None,
            ResidentChange::Assign | ResidentChange::AssignWithState(_) => {}
        }
    }
}

impl PairedRoomResident {
    fn prepare(
        prepared: &PreparedRoom,
        spec: PreparedResidentSpec,
        stat_cost: &Table,
    ) -> io::Result<Self> {
        if let Some(state) = spec.timed_state {
            state.validate()?;
        }
        let state_stat = spec
            .state_stat
            .map(|stat| {
                let state = spec.timed_state.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "prepared resident state stat requires a timed state",
                    )
                })?;
                stat.prepare(stat_cost, spec.unit_id, state.state)
            })
            .transpose()?;
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident must be on a clear wire-representable point in the prepared rooms",
            )
        };
        let RoomPlacement { room, position } = prepared
            .clear_room_placement(spec.position)
            .ok_or_else(invalid)?;
        let resident = room_resident::RoomResident::new(
            room_resident::ResidentIdentity {
                room,
                unit_id: spec.unit_id,
            },
            spec.lifetime,
            spec.timed_state,
            spec.prompt.map(|prompt| prompt.after),
        );
        Ok(Self {
            resident,
            class_id: spec.class_id,
            position,
            state_stat,
            prompt_radius: spec.prompt.map(|prompt| prompt.radius),
            quest_prompt: None,
            interaction: None,
            position_on_clear: None,
        })
    }

    fn begin_frame(&mut self, frame: u32, input_free: bool) -> io::Result<bool> {
        let accepted = self.resident.begin_frame(frame)?;
        if accepted {
            if let Some(interaction) = &mut self.interaction {
                interaction.requests = [None; 2];
            }
            if let Some(cue) = &mut self.position_on_clear {
                cue.input_free = input_free;
                cue.pending = None;
            }
        }
        Ok(accepted)
    }

    fn stage_interaction(&mut self, seat: usize, peer: Peer, frame: u32, command: &c2s::Interact) {
        if let Some(interaction) = &mut self.interaction
            && command.unit_type == u32::from(UNIT_MONSTER)
            && command.unit_id == self.resident.identity().unit_id.get()
            && let Some(publication) = self.resident.walk_publication(peer, frame)
        {
            // Repeated requests from this connection share one reply per frame.
            interaction.requests[seat] = Some((peer, publication));
        }
    }

    fn is_interaction_reply(&self, message: &ServerMessage) -> bool {
        self.interaction.is_some()
            && matches!(message, ServerMessage::NpcInfo(info)
                if info.unit_type == UNIT_MONSTER
                    && info.unit_id == self.resident.identity().unit_id.get()
                    && info.count == 0
                    && info.padding == 0
                    && info.entries.is_empty())
    }

    fn observe(
        &mut self,
        frame: u32,
        snapshots: [Option<PeerSnapshot<'_>>; 2],
        rooms: [Option<RoomIdentity>; 2],
        topology: &PreparedRoomTopology,
        egress: &mut [Option<RoomEgress>; 2],
        mutually_visible: bool,
    ) -> [Option<PeerReply>; 2] {
        use room_resident::{ResidentChange, ResidentViewer};

        let state_packet = |message: StateMessage| {
            message
                .to_server_message(|_| None)
                .expect("validated statless resident state must fit the wire")
        };
        let identity = self.resident.identity();
        let ready = snapshots.map(|snapshot| snapshot.map(|snapshot| snapshot.peer));
        let viewers = std::array::from_fn(|seat| {
            Some(ResidentViewer {
                peer: ready[seat]?,
                sees_room: room_in_view(topology, rooms[seat]?, identity.room),
            })
        });
        let distance = |position: Position| {
            u32::from(position.x.abs_diff(self.position[0]))
                + u32::from(position.y.abs_diff(self.position[1]))
        };
        // Use the committed position and the publication from before this observation.
        // Its assignment may still be queued. Ordinary FIFO orders it before the reply.
        // An assignment emitted below cannot authorize a request on the same frame.
        let interaction_replies = if let Some(interaction) = &mut self.interaction {
            let requests = std::mem::take(&mut interaction.requests);
            std::array::from_fn(|seat| {
                let (peer, publication) = requests[seat]?;
                let viewer = viewers[seat]?;
                let position = snapshots[seat]?.position;
                (viewer.peer == peer
                    && viewer.sees_room
                    && distance(position) <= u32::from(interaction.radius)
                    && self.resident.walk_publication(peer, frame) == Some(publication))
                .then_some(PeerReply {
                    to: peer.connection,
                    message: ServerMessage::NpcInfo(s2c::NpcInfo {
                        unit_type: UNIT_MONSTER,
                        unit_id: identity.unit_id.get(),
                        count: 0,
                        padding: 0,
                        // The fixed-width codec writes all eight empty entries.
                        entries: Vec::new(),
                    }),
                })
            })
        } else {
            [None, None]
        };
        let candidates = self.prompt_radius.map_or([None; 2], |radius| {
            std::array::from_fn(|seat| {
                let viewer = viewers[seat].filter(|viewer| viewer.sees_room)?;
                let position = snapshots[seat]?.position;
                (distance(position) <= u32::from(radius)).then_some(viewer.peer)
            })
        });
        let prompt = self.resident.take_interaction_prompt(frame, candidates);
        for (seat, observation) in self
            .resident
            .observe(frame, viewers)
            .into_iter()
            .enumerate()
        {
            let Some(observation) = observation else {
                continue;
            };
            debug_assert_eq!(ready[seat], Some(observation.peer));
            if seat == 0
                && let Some(cue) = &mut self.position_on_clear
            {
                cue.observe_primary(frame, observation, snapshots[1], mutually_visible);
            }
            let recipient = egress[seat]
                .as_mut()
                .expect("ready resident viewer has room egress");
            let unit_id = observation.resident.unit_id;
            match observation.change {
                ResidentChange::Assign | ResidentChange::AssignWithState(_) => {
                    if let Some(prompt) = &mut self.quest_prompt
                        && let Some(since) = self.resident.observed_since()
                    {
                        prompt.first_assignment(since, identity);
                    }
                    recipient.push(
                        observation.edge,
                        assign_prepared_npc(unit_id, self.class_id, self.position),
                    );
                    if let ResidentChange::AssignWithState(state) = observation.change {
                        recipient.push(
                            observation.edge,
                            self.state_stat.as_ref().map_or_else(
                                || {
                                    state_packet(StateMessage::All {
                                        unit_type: UNIT_MONSTER,
                                        unit_id: unit_id.get(),
                                        states: vec![(state, None)],
                                    })
                                },
                                |packets| packets.snapshot.clone(),
                            ),
                        );
                    }
                }
                ResidentChange::StateOn(state) => recipient.push(
                    None,
                    self.state_stat.as_ref().map_or_else(
                        || {
                            state_packet(StateMessage::On {
                                unit_type: UNIT_MONSTER,
                                unit_id: unit_id.get(),
                                state,
                            })
                        },
                        |packets| packets.activation.clone(),
                    ),
                ),
                ResidentChange::StateOff(state) => recipient.push(
                    None,
                    state_packet(StateMessage::Off {
                        unit_type: UNIT_MONSTER,
                        unit_id: unit_id.get(),
                        state,
                    }),
                ),
                ResidentChange::Withdraw => recipient.push(
                    observation.edge,
                    ServerMessage::RemoveUnit(prepared_npc_removal(unit_id)),
                ),
                ResidentChange::Expire => {
                    recipient.push_previous_room_delete(prepared_npc_removal(unit_id));
                }
            }
        }
        if let Some(peer) = prompt
            && let Some(seat) = ready.iter().position(|&viewer| viewer == Some(peer))
        {
            egress[seat]
                .as_mut()
                .expect("ready prompt recipient has room egress")
                .push(
                    None,
                    ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract {
                        unit_type: UNIT_MONSTER,
                        unit_id: identity.unit_id.get(),
                    }),
                );
        }
        interaction_replies
    }
}

/// Nearby rooms in authored order, including the owner's room. Room IDs need only support equality
/// for adjacency checks.
fn egress_room_id(room: RoomIdentity) -> u32 {
    let [x, y] = room.tile;
    (u32::from(room.area) << 24) ^ (u32::from(x) << 12) ^ u32::from(y)
}

fn active_rooms(topology: &PreparedRoomTopology, center: RoomIdentity) -> Vec<RoomIdentity> {
    topology
        .visible(center, None)
        .map_or_else(Vec::new, Iterator::collect)
}

fn room_in_view(topology: &PreparedRoomTopology, viewer: RoomIdentity, room: RoomIdentity) -> bool {
    viewer == room
        || topology
            .visible(viewer, None)
            .is_some_and(|mut visible| visible.any(|candidate| candidate == room))
}

struct OwnerEncounter {
    room: RoomIdentity,
    target: Option<PreparedEncounterTarget>,
    loot: Option<OwnerLoot>,
    target_life_q8: u16,
    state: OwnerEncounterState,
}

enum OwnerEncounterState {
    Pending(PreparedEncounterSpec),
    Active(Encounter),
    Defeated,
    DefeatedWithdrawn,
    Finished,
}

impl OwnerEncounter {
    fn new(room: RoomIdentity, prepared: PreparedOwnerEncounter, loot: Option<OwnerLoot>) -> Self {
        Self {
            room,
            target: prepared.target,
            loot,
            target_life_q8: prepared.spec.initial_target_life_q8.get(),
            state: OwnerEncounterState::Pending(prepared.spec),
        }
    }

    fn commit_actor_step(&mut self, destination: [u16; 2]) -> Option<ServerMessage> {
        let (OwnerEncounterState::Active(actor), Some(target)) =
            (&mut self.state, &mut self.target)
        else {
            return None;
        };

        actor.set_actor_position(destination.map(i32::from));
        target.position = destination;
        let [x, y] = destination;
        Some(ServerMessage::NpcMove(s2c::NpcMove {
            unit_id: target.spec.unit_id.get(),
            message: 1, // Untargeted Walk action.
            x,
            y,
            life: 1, // The coordinate Walk writer puts the path step here.
            hit_class: 0,
            path_type: 7, // Straight.
            velocity: 75,
            max_distance: 5,
        }))
    }

    fn loot_in_room(&mut self, room: RoomIdentity) -> Option<&mut OwnerLoot> {
        if self.room != room || !matches!(self.state, OwnerEncounterState::Defeated) {
            return None;
        }
        self.loot.as_mut()
    }

    fn advance(
        &mut self,
        frame: u64,
        placement: RoomPlacement,
        strike: bool,
        packets: &mut Vec<ServerMessage>,
    ) -> io::Result<()> {
        self.advance_with_vitals(frame, placement, strike, None, packets)
    }

    fn advance_with_vitals(
        &mut self,
        frame: u64,
        placement: RoomPlacement,
        strike: bool,
        settled_vitals: Option<OwnerVitals>,
        packets: &mut Vec<ServerMessage>,
    ) -> io::Result<()> {
        if self.room != placement.room {
            packets.extend(self.finish_on_room_exit(frame)?);
            return Ok(());
        }

        let target_position = placement.position.map(i32::from);
        match &mut self.state {
            OwnerEncounterState::Pending(spec) => {
                let first_action_frame = frame
                    .checked_add(spec.first_action_delay.get())
                    .ok_or_else(|| {
                        io::Error::other("authored encounter deadline exceeds the frame range")
                    })?;
                let config = EncounterConfig {
                    actor_position: spec.actor_position,
                    target_position,
                    actor_health: spec.actor_health,
                    first_action_frame,
                    action_period: spec.action_period,
                    action_radius: spec.action_radius,
                    seed: spec.seed,
                };
                let mut actor = if let Some(target) = self.target {
                    Encounter::new_with_owner_strike(config, target.strike_config())
                } else {
                    Encounter::new(config)
                };
                actor.advance(frame, &[]).map_err(io::Error::other)?;
                self.state = OwnerEncounterState::Active(actor);
                if let Some(target) = self.target {
                    packets.push(target.assign(Life128(128)));
                }
                packets.push(self.life_packet());
            }
            OwnerEncounterState::Active(actor) => {
                let actions = [
                    EncounterCommand::MoveTarget(target_position),
                    EncounterCommand::StrikeActor,
                ];
                let actions = &actions[..1 + usize::from(strike)];
                let step = actor.advance(frame, actions).map_err(io::Error::other)?;
                if step.actor_health == 0 {
                    if let Some(target) = self.target {
                        self.state = OwnerEncounterState::Defeated;
                        packets.push(target.defeat());
                        if let Some(loot) = &mut self.loot
                            && let Some(ground) = loot.state.publish_committed_defeat(frame)
                        {
                            loot.link_ground(self.room);
                            packets.push(ground);
                        }
                    } else {
                        self.state = OwnerEncounterState::Finished;
                    }
                } else if let Some(damage) = step.damage_to_target {
                    let damage_q8 = damage.saturating_mul(LIFE_POINT_Q8);
                    let previous_life = self.target_life_q8;
                    let life_q8 = u32::from(previous_life).saturating_sub(damage_q8);
                    self.target_life_q8 = life_q8 as u16;
                    let packet = settled_vitals.and_then(|vitals| {
                        vitals.after_life_change(
                            u32::from(previous_life),
                            life_q8,
                            placement.position,
                        )
                    });
                    packets.push(packet.unwrap_or_else(|| self.life_packet()));
                    if self.target_life_q8 == 0 {
                        if let Some(target) = self.target {
                            packets.push(target.withdraw());
                        }
                        self.state = OwnerEncounterState::Finished;
                    }
                }
            }
            OwnerEncounterState::Defeated
            | OwnerEncounterState::DefeatedWithdrawn
            | OwnerEncounterState::Finished => {}
        }
        Ok(())
    }

    fn life_packet(&self) -> ServerMessage {
        authored_reward_attribute(OWNER_LIFE_STAT, u32::from(self.target_life_q8))
    }

    fn finish_on_room_exit(&mut self, frame: u64) -> io::Result<Option<ServerMessage>> {
        let visible_target = match &mut self.state {
            OwnerEncounterState::Active(actor) => {
                actor
                    .advance(frame, &[EncounterCommand::TargetLeft])
                    .map_err(io::Error::other)?;
                self.target
            }
            OwnerEncounterState::Defeated => {
                // The exact owner keeps the defeat for saving after the target leaves view.
                self.state = OwnerEncounterState::DefeatedWithdrawn;
                return Ok(self.target.map(PreparedEncounterTarget::withdraw));
            }
            OwnerEncounterState::DefeatedWithdrawn => return Ok(None),
            OwnerEncounterState::Pending(_) | OwnerEncounterState::Finished => None,
        };
        self.state = OwnerEncounterState::Finished;
        Ok(visible_target.map(PreparedEncounterTarget::withdraw))
    }
}

impl PlacedOwner {
    fn town_movement_inputs(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
        replies: &mut Vec<ServerMessage>,
    ) -> Vec<OwnerMovementInput> {
        commands
            .iter()
            .filter_map(|command| {
                let (point, input) = match *command {
                    // The host's exact-frame decoder gives these their own variants.
                    ClientMessage::StaminaOn(_) => return Some(OwnerMovementInput::StartRunning),
                    ClientMessage::StaminaOff(_) => return Some(OwnerMovementInput::StopRunning),
                    ClientMessage::Move(MoveCommand::Walk(point)) => (
                        point,
                        OwnerMovementInput::Walk(ReadyOwnerWalk::Point(point)),
                    ),
                    ClientMessage::Move(MoveCommand::Run(point)) => {
                        (point, OwnerMovementInput::Run(point))
                    }
                    _ => return None,
                };
                match self.coordinate_movement.validate(
                    frame,
                    self.unit_id,
                    self.placement.position,
                    point,
                ) {
                    Ok(()) => Some(input),
                    Err(correction) => {
                        replies.extend(correction.map(ServerMessage::Reassign));
                        None
                    }
                }
            })
            .collect()
    }

    fn set_walk_destination(
        &mut self,
        destination: Option<[u16; 2]>,
        target: Option<ResidentWalkTarget>,
    ) {
        if let Some(point) = destination {
            self.path_sp1 = point;
        }
        self.walk_destination = destination.filter(|&point| point != self.placement.position);
        self.walk_target = self.walk_destination.and(target);
        if self.walk_destination.is_none() {
            self.movement_mode = OwnerMovementMode::Neutral;
        }
    }

    fn belongs_to(&self, player: &UnplacedPlayer) -> bool {
        self.unit_id == player.unit_id && self.peer == player.peer
    }

    fn advance_inventory(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
        baseline: &[u8],
        hotkeys: &HotkeyImage,
        validation: &CharacterValidation,
        packets: &mut Vec<ServerMessage>,
    ) {
        let (Some(saved), Some(inventory)) = (&self.saved_items, &mut self.inventory) else {
            return;
        };
        let mut loot = self
            .encounter
            .as_mut()
            .and_then(|encounter| encounter.loot_in_room(self.placement.room));
        let schema = &validation.stat_schema;
        let tables = &validation.item_tables;
        let fits_save = |inventory: &OwnerInventory,
                         planned: Option<&InventoryMove>,
                         pending_pickup: Option<InventorySnapshotAppend>| {
            let plan = inventory.save_plan(planned, pending_pickup);
            let edits = plan
                .changes
                .iter()
                .map(|change| change.saved_edit(baseline))
                .collect::<Vec<_>>();
            prepare_inventory_draft(
                baseline,
                hotkeys,
                schema,
                tables,
                &edits,
                plan.append,
                LOCAL_SAVE_LIMIT,
            )
            .is_ok()
        };

        let mut queued_budget = None;
        let mut exchanged = false;
        for command in commands {
            if let Some(planned) = inventory.plan_move(command, self.unit_id.get(), saved, tables) {
                if !fits_save(inventory, Some(&planned), None) {
                    continue;
                }
                let exchange = planned.is_exchange();
                if exchange || queued_budget.is_some() {
                    // A partition's room delta can nearly fill the queue. Measure
                    // its prefix once, including if this exchange is rejected.
                    // A partition encounter finishes silently on the first room exit.
                    // Named targets, ground loot, and idle status use singleton rooms.
                    let budget = queued_budget.get_or_insert_with(|| {
                        let mut budget = QueuedMessageBudget::default();
                        budget.try_append(packets.iter()).ok()?;
                        Some(budget)
                    });
                    if !budget
                        .as_mut()
                        .is_some_and(|budget| budget.try_append(planned.messages()).is_ok())
                    {
                        if exchange || exchanged {
                            continue;
                        }
                        // Preserve the established behavior of an ordinary move
                        // when no exchange has been committed this frame.
                        *budget = None;
                    }
                }
                inventory.commit(planned, packets);
                exchanged |= exchange;
            } else if let Some(loot) = &mut loot
                && let ClientMessage::DropItem(request) = command
            {
                if let Some(message) = loot
                    .state
                    .plan_return(request.item_id, self.placement.position)
                    && inventory.detach_acquired_cursor(
                        request.item_id,
                        || match &mut queued_budget {
                            Some(Some(budget)) => {
                                budget.try_append(std::iter::once(&message)).is_ok()
                            }
                            Some(None) => !exchanged,
                            None => true,
                        },
                    )
                {
                    loot.state.commit_return(frame);
                    loot.link_ground(self.placement.room);
                    packets.push(message);
                }
            } else if let Some(loot) = &mut loot
                && !inventory.has_cursor()
                && loot.state.grounded_before(frame)
            {
                let footprint = loot.footprint;
                if let Some((append, packet)) =
                    loot.state
                        .try_pickup(command, self.placement.position, |append, packet| {
                            let can_place = match append.placement {
                                SavedCompactPlacement::Bag { x, y } => {
                                    inventory.bag_has_space(saved, tables, [x, y], footprint)
                                }
                                SavedCompactPlacement::Cursor { .. } => {
                                    tables.item_component(append.item.code).is_some()
                                }
                            };
                            if !can_place || !fits_save(inventory, None, Some(append)) {
                                return false;
                            }
                            let message = ServerMessage::ItemWorld(packet.clone());
                            match &mut queued_budget {
                                Some(Some(budget)) => budget.try_append([&message]).is_ok(),
                                Some(None) => false,
                                None => QueuedMessageBudget::default()
                                    .try_append(packets.iter().chain([&message]))
                                    .is_ok(),
                            }
                        })
                {
                    inventory.attach_pickup(append, &packet, footprint);
                    loot.ground.pick_up(self.placement.room, loot.state.item_id());
                    packets.push(ServerMessage::ItemWorld(packet));
                }
            }
        }
    }
}

impl PreparedRoom {
    fn is_clear_subtile(&self, position: [u16; 2], blocked_point: Option<[u16; 2]>) -> bool {
        Some(position) != blocked_point
            && self
                .collision
                .mask_at_world_subtile(position.map(i64::from))
                .is_some_and(|mask| mask & self.blocking_mask == 0)
    }

    fn clear_room_placement(&self, position: [i32; 2]) -> Option<RoomPlacement> {
        let [Ok(x), Ok(y)] = position.map(u16::try_from) else {
            return None;
        };
        let position = [x, y];
        let room = self
            .topology
            .room_at(position.map(i64::from))
            .filter(|_| self.is_clear_subtile(position, None))?;
        Some(RoomPlacement { room, position })
    }

    fn read(
        archives: &mut DataSource,
        expansion: bool,
        town: &StartingTown,
        spec: PreparedRoomSpec,
        partition: Option<&[[Range<usize>; 2]]>,
    ) -> io::Result<Self> {
        let preset = town.preset.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("selected town {} does not use a preset", town.level_id),
            )
        })?;
        Self::read_level(archives, expansion, town.level_id, preset, spec, partition)
    }

    fn read_level(
        archives: &mut DataSource,
        expansion: bool,
        level_id: u16,
        preset: ValidatedLevelPreset,
        spec: PreparedRoomSpec,
        partition: Option<&[[Range<usize>; 2]]>,
    ) -> io::Result<Self> {
        let complete_singleton = spec.single_room_neighborhood && partition.is_none();
        let collision = match spec.variant {
            PreparedPresetVariant::Explicit(slot) => {
                let inputs =
                    load_level_collision_inputs(archives, expansion, preset, slot, spec.crop)?;
                compose_preset_collision(
                    &inputs.grid,
                    spec.tile_origin,
                    inputs.dt1.into_iter().flat_map(|(_, records)| records),
                )
            }
            PreparedPresetVariant::Seeded(seed) => {
                let (prepared, _selected_slot) = load_seeded_collision_inputs(
                    archives,
                    expansion,
                    preset,
                    seed,
                    spec.crop,
                    complete_singleton,
                )?;
                compose_seeded_preset_collision(prepared, spec.tile_origin)
            }
        }
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let topology = PreparedRoomTopology::new(&collision, level_id, partition)?;
        Ok(Self {
            level_id,
            preset,
            collision,
            topology,
            blocking_mask: spec.blocking_mask,
            act: spec.act,
            single_room_neighborhood: complete_singleton,
        })
    }
}

impl PreparedOwnerRoom {
    fn current_walk_mode(&self) -> Option<ordinary_walk::WalkObservation> {
        let cursor = self.occupant.as_ref()?.ordinary_walk.as_ref()?;
        Some(cursor.current_mode(self.ordinary_walk.as_ref()?))
    }

    fn new(
        prepared: Arc<PreparedRoom>,
        entry: [i64; 2],
        town: &StartingTown,
        complete_neighborhood: bool,
    ) -> io::Result<Self> {
        let room = Self {
            generated_floor: None,
            ordinary_walk: None,
            prepared,
            level_link: None,
            entry,
            complete_neighborhood,
            active_room: None,
            occupant: None,
            player_emotes_enabled: false,
            idle_status_delay: None,
            life_recurrence: None,
            idle_experience: None,
            waypoint: None,
            prepared_equipped_root: false,
            strength_allocation_enabled: false,
            owner_life_from_save: false,
            owner_alignment: None,
            encounter_spec: None,
            target_loot: None,
            saved_item_ids: SavedItemIds::default(),
        };
        room.resolve(town)?;
        Ok(room)
    }

    fn configure_owner_alignment(
        rooms: &mut [Self],
        validation: &CharacterValidation,
        archives: &mut DataSource,
    ) -> io::Result<()> {
        if rooms.is_empty()
            || rooms
                .iter()
                .any(|room| !room.prepared.single_room_neighborhood || room.prepared.act.is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "owner alignment configuration requires a complete prepared single room and act",
            ));
        }
        let metadata = validation.read_owner_alignment(archives)?;
        for room in rooms {
            room.owner_alignment = Some(metadata);
        }
        Ok(())
    }

    fn initial_owner_alignment(&self) -> Option<OwnerAlignment> {
        self.owner_alignment.map(OwnerAlignment::new)
    }

    fn resolve(&self, town: &StartingTown) -> io::Result<RoomPlacement> {
        if town.level_id != self.prepared.level_id || town.preset != Some(self.prepared.preset) {
            return Err(io::Error::other(
                "prepared room does not match the selected town preset",
            ));
        }
        let mask = self
            .prepared
            .collision
            .mask_at_world_subtile(self.entry)
            .ok_or_else(|| io::Error::other("prepared entry is outside the room"))?;
        if mask & self.prepared.blocking_mask != 0 {
            return Err(io::Error::other("prepared entry is blocked"));
        }

        let room = self
            .prepared
            .topology
            .room_at(self.entry)
            .ok_or_else(|| io::Error::other("prepared entry does not belong to a room"))?;
        let coordinate = |value| {
            u16::try_from(value).map_err(|_| {
                io::Error::other("prepared room does not fit the world packet coordinates")
            })
        };
        let [x, y] = self.entry;
        Ok(RoomPlacement {
            room,
            position: [coordinate(x)?, coordinate(y)?],
        })
    }

    fn stage_owner(
        &self,
        player: &UnplacedPlayer,
        placement: RoomPlacement,
        saved_items: Option<SavedPlayerItems>,
        inventory: Option<OwnerInventory>,
        saved_vitals: Option<PlainSavedVitals>,
        saved_intro2: [u8; 8],
    ) -> PlacedOwner {
        let loot = match &self.target_loot {
            Some(TargetLoot::Awaiting {
                template,
                footprint,
            }) => Some(OwnerLoot {
                state: template.start(),
                footprint: *footprint,
                ground: Default::default(),
            }),
            _ => None,
        };
        // A qualified scalar idle-status owner stays in the starting town,
        // where a running step does not debit stamina.
        let town_stamina_q8 = saved_vitals
            .filter(|saved| {
                self.idle_status_delay.is_some() && self.level_link.is_none() && saved.life_q8 != 0
            })
            .map(|saved| saved.restored_stamina_q8);
        // Existing status and recurrence policies require positive maximum stamina.
        let saved_vitals = saved_vitals.filter(|saved| saved.restored_stamina_q8 != 0);
        let life_recurrence = saved_vitals.and_then(|saved| {
            self.life_recurrence?
                .attach(saved.life_q8, saved.max_life_q8)
        });
        let vitals = saved_vitals
            .filter(|saved| saved.life_q8 != 0)
            .and_then(|saved| saved.status);
        PlacedOwner {
            unit_id: player.unit_id,
            pending_player_emote: None,
            peer: player.peer,
            owner_alignment: self.initial_owner_alignment(),
            placement,
            saved_intro2,
            revealed_center: placement.room,
            coordinate_movement: CoordinateMovement::default(),
            ordinary_walk: self
                .ordinary_walk
                .as_ref()
                .map(|_| ordinary_walk::WalkCursor::new(placement.position)),
            movement_mode: OwnerMovementMode::Neutral,
            town_stamina_q8,
            walk_destination: None,
            path_sp1: [0, 0],
            walk_target: None,
            target_walk_step: None,
            saved_items,
            inventory,
            vitals,
            life_recurrence,
            idle_status: self
                .idle_status_delay
                .filter(|_| vitals.is_some())
                .map(IdleOwnerStatus::new),
            idle_experience: self
                .idle_experience
                .as_ref()
                .and_then(PreparedIdleExperience::attach),
            pending_saved_experience: None,
            strength_allocation: None,
            overhead: overhead::ScalarOverhead::default(),
            waypoint: self.waypoint.map(PreparedWaypoint::attach),
            encounter: self
                .encounter_spec
                .map(|spec| OwnerEncounter::new(placement.room, spec, loot)),
        }
    }

    fn commit(&mut self, owner: PlacedOwner, town: &StartingTown) {
        self.active_room = Some(owner.placement.room);
        if let Some(generated) = &mut self.generated_floor {
            generated.commit(&owner, town);
        }
        if let Some(walk) = &self.ordinary_walk {
            walk.place(Some(owner.placement.position));
        }
        self.occupant = Some(owner);
    }

    fn append_bootstrap(
        &self,
        placement: RoomPlacement,
        unit_id: NonZeroU32,
        town: &StartingTown,
        act_timer: Option<&s2c::ActTimer>,
        packets: &mut Vec<ServerMessage>,
    ) {
        if let Some(act) = self.prepared.act {
            packets.extend([
                ServerMessage::LoadAct(s2c::LoadAct {
                    act: town.act,
                    game_seed: act.map_seed,
                    town_area: town.level_id,
                    object_seed: act.object_seed,
                }),
                ServerMessage::ActTimer(act_timer.cloned().unwrap_or_else(|| act.timer())),
            ]);
        }
        packets.extend(
            self.prepared
                .topology
                .visible(placement.room, None)
                .expect("resolved owner position belongs to the prepared topology")
                .map(RoomIdentity::reveal),
        );
        if let Some(waypoint) = self.waypoint {
            packets.push(waypoint.assignment());
        }
        let [x, y] = placement.position;
        packets.push(ServerMessage::Reassign(s2c::Reassign {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id: unit_id.get(),
            x,
            y,
            reassign: 1,
        }));
    }

    fn release(&mut self) {
        if let Some(generated) = &mut self.generated_floor {
            generated.release();
        }
        if let Some(walk) = &self.ordinary_walk {
            walk.place(None);
        }
        self.occupant = None;
        self.active_room = None;
    }

    fn placed_owner(&self) -> Option<&PlacedOwner> {
        let active = self.active_room?;
        let occupant = self.occupant.as_ref()?;
        (occupant.placement.room == active
            && self
                .region_for(active)
                .topology
                .room_at(occupant.placement.position.map(i64::from))
                == Some(active))
        .then_some(occupant)
    }

    fn owner_ready(&self, player: &UnplacedPlayer) -> bool {
        self.complete_neighborhood
            && self.prepared.act.is_some()
            && self
                .placed_owner()
                .is_some_and(|owner| owner.belongs_to(player))
    }

    fn region_for(&self, room: RoomIdentity) -> &PreparedRoom {
        self.level_link
            .as_ref()
            .filter(|link| link.level.level_id == u16::from(room.area))
            .map_or(self.prepared.as_ref(), |link| &link.level)
    }

    fn advance_movement(
        &mut self,
        inputs: impl IntoIterator<Item = OwnerMovementInput>,
        resident: Option<ResidentWalkView>,
        blocked_point: Option<[u16; 2]>,
        door: Option<&timed_door::TimedDoor>,
    ) -> Option<ResidentWalkTarget> {
        let prepared = &self.prepared;
        let link = self.level_link.as_ref();
        let locate = |point: [u16; 2]| {
            let point = point.map(i64::from);
            if let Some(link) = link
                && let Some(room) = link.level.topology.room_at(point)
            {
                return Some((&link.level, room));
            }
            prepared
                .topology
                .room_at(point)
                .map(|room| (prepared.as_ref(), room))
        };
        let is_clear = |point| {
            if door.is_some_and(|door| door.collision_mask_at(point) != 0) {
                return false;
            }
            if link.is_none() {
                return prepared.is_clear_subtile(point, blocked_point);
            }
            locate(point).is_some_and(|(region, _)| region.is_clear_subtile(point, blocked_point))
        };
        let allows_step = |from, to| {
            link.is_none_or(|link| {
                link.connects(from, to)
                    || locate(from)
                        .zip(locate(to))
                        .is_some_and(|((_, from), (_, to))| from.area == to.area)
            })
        };
        let topology = &prepared.topology;
        let owner = self.occupant.as_mut().expect("ready room has an owner");
        let position = owner.placement.position;
        let room = owner.placement.room;
        let changes_both_axes = |[x, y]: [u16; 2]| position[0] != x && position[1] != y;
        let can_walk = |destination, excluded_center| {
            let is_clear = |point| Some(point) != excluded_center && is_clear(point);
            // Room rectangles contain the whole diagonal and both flanks when
            // they contain its endpoints. Cardinal paths may cross rooms.
            is_clear(destination)
                && (!changes_both_axes(destination)
                    || locate(destination).is_some_and(|(_, next)| next == room))
                && clear_walk_corridor_with_edges(position, destination, &is_clear, &allows_step)
        };
        let resolve_walk = |walk| match walk {
            ReadyOwnerWalk::Point(point) => {
                let destination = [point.x, point.y];
                can_walk(destination, None).then_some((destination, None))
            }
            ReadyOwnerWalk::Target {
                unit_type,
                unit_id,
                publication,
            } if unit_type == u32::from(UNIT_MONSTER) => {
                let view = resident.filter(|view| {
                    view.target.unit_id.get() == unit_id && view.target.publication == publication
                })?;
                let destination = view.approach(position, topology, |point| {
                    if point == position {
                        is_clear(point)
                    } else {
                        can_walk(point, Some(view.placement.position))
                    }
                })?;
                Some((destination, Some(view.target)))
            }
            _ => None,
        };
        let mut accepted = None;
        for input in inputs {
            let (walk, mode) = match input {
                OwnerMovementInput::StartRunning => {
                    if owner.movement_mode == OwnerMovementMode::Walk
                        && owner.town_stamina_q8.is_some_and(|stamina| stamina != 0)
                    {
                        owner.movement_mode = OwnerMovementMode::Run;
                    }
                    continue;
                }
                OwnerMovementInput::StopRunning => {
                    if owner.movement_mode == OwnerMovementMode::Run {
                        owner.movement_mode = OwnerMovementMode::Walk;
                    }
                    continue;
                }
                OwnerMovementInput::Walk(walk) => (walk, OwnerMovementMode::TownWalk),
                OwnerMovementInput::Run(point) => {
                    let mode = if owner.town_stamina_q8.is_some_and(|stamina| stamina != 0) {
                        OwnerMovementMode::Run
                    } else {
                        OwnerMovementMode::TownWalk
                    };
                    (ReadyOwnerWalk::Point(point), mode)
                }
            };
            // Select the first traversable destination. Later mode commands still
            // see this route before the single committed step for the frame.
            if accepted.is_none()
                && let Some((destination, target)) = resolve_walk(walk)
            {
                owner.set_walk_destination(Some(destination), target);
                if owner.town_stamina_q8.is_some() && owner.walk_destination.is_some() {
                    owner.movement_mode = mode;
                }
                accepted = Some((destination, target));
            }
        }
        let destination = owner.walk_destination?;
        let resident_center = resident
            .filter(|view| Some(view.target) == owner.walk_target)
            .map(|view| view.placement.position);
        if owner.walk_target.is_some() && resident_center.is_none() {
            owner.set_walk_destination(None, None);
            return None;
        }
        let is_clear_for_route = |point| Some(point) != resident_center && is_clear(point);
        let Some(step) = next_clear_walk_subtile(position, destination, &is_clear_for_route)
            .filter(|&step| allows_step(position, step))
        else {
            owner.set_walk_destination(None, None);
            return None;
        };
        let (_, new_room) = locate(step).expect("clear subtile belongs to the prepared topology");
        if changes_both_axes(step) && new_room != room {
            owner.set_walk_destination(None, None);
            return None;
        }
        owner.placement = RoomPlacement {
            room: new_room,
            position: step,
        };
        self.active_room = Some(new_room);
        if step == destination {
            owner.set_walk_destination(None, None);
        }
        accepted.and_then(|(_, target)| target)
    }

    fn take_room_delta(&mut self) -> RoomDelta {
        let owner = self.occupant.as_mut().expect("ready room has an owner");
        let new = owner.placement.room;
        let old = std::mem::replace(&mut owner.revealed_center, new);
        if new == old {
            return RoomDelta::default();
        }
        let same_level = new.area == old.area;
        RoomDelta {
            entered: self
                .region_for(new)
                .topology
                .visible(new, same_level.then_some(old))
                .expect("prepared crossing has both rooms")
                .collect(),
            exited: self
                .region_for(old)
                .topology
                .visible(old, same_level.then_some(new))
                .expect("prepared crossing has both rooms")
                .collect(),
        }
    }
}

impl ResidentWalkView {
    fn approach(
        self,
        origin: [u16; 2],
        topology: &PreparedRoomTopology,
        reachable: impl Fn([u16; 2]) -> bool,
    ) -> Option<[u16; 2]> {
        let [x, y] = self.placement.position;
        // A step changes either coordinate by at most one. Equal-length routes
        // use the first candidate in this fixed order.
        [
            x.checked_sub(1).map(|west| [west, y]),
            x.checked_add(1).map(|east| [east, y]),
            y.checked_sub(1).map(|north| [x, north]),
            y.checked_add(1).map(|south| [x, south]),
        ]
        .into_iter()
        .flatten()
        .filter(|point| topology.room_at(point.map(i64::from)) == Some(self.placement.room))
        .filter(|&point| reachable(point))
        .min_by_key(|[x, y]| origin[0].abs_diff(*x).max(origin[1].abs_diff(*y)))
    }
}

fn coordinate_walks(commands: &[ClientMessage]) -> impl Iterator<Item = ReadyOwnerWalk> + '_ {
    commands.iter().filter_map(|command| match command {
        ClientMessage::Move(MoveCommand::Walk(point)) => Some(ReadyOwnerWalk::Point(*point)),
        _ => None,
    })
}

fn clear_walk_corridor(
    position: [u16; 2],
    destination: [u16; 2],
    is_clear: &impl Fn([u16; 2]) -> bool,
) -> bool {
    clear_walk_corridor_with_edges(position, destination, is_clear, &|_, _| true)
}

fn clear_walk_corridor_with_edges(
    mut position: [u16; 2],
    destination: [u16; 2],
    is_clear: &impl Fn([u16; 2]) -> bool,
    allows_step: &impl Fn([u16; 2], [u16; 2]) -> bool,
) -> bool {
    while let Some(step) = next_clear_walk_subtile(position, destination, is_clear)
        .filter(|&step| allows_step(position, step))
    {
        if step == destination {
            return true;
        }
        position = step;
    }
    false
}

fn next_clear_walk_subtile(
    [x, y]: [u16; 2],
    [target_x, target_y]: [u16; 2],
    is_clear: &impl Fn([u16; 2]) -> bool,
) -> Option<[u16; 2]> {
    use std::cmp::Ordering::{Equal, Greater, Less};

    let dx = x.abs_diff(target_x);
    let dy = y.abs_diff(target_y);
    let diagonal = dx != 0 && dy != 0;
    if (dx == 0 && dy == 0) || (diagonal && dx != dy) {
        return None;
    }

    let towards = |from: u16, to: u16| match from.cmp(&to) {
        Less => from + 1,
        Greater => from - 1,
        Equal => from,
    };
    let step = [towards(x, target_x), towards(y, target_y)];
    if diagonal && (!is_clear([step[0], y]) || !is_clear([x, step[1]])) {
        return None;
    }
    is_clear(step).then_some(step)
}

struct CharacterValidation {
    stat_schema: SavedStatSchema,
    experience: experience_bin::SkillCapSource,
    owner_alignment_width: Option<SendWidth>,
    neutral_vital_stats: bool,
    item_tables: ItemSaveTables,
    hirelings: Option<HirelingTables>,
    /// The tables that rewrite saves of versions 0x5C to 0x5F; none when the data lacks them.
    old_saves: Option<old_save::OldSaveTables>,
    levels: LevelTable,
    /// Appearance and stamina data for saving, if available in the installed tables.
    derived: Option<save_file::DerivedSaveTables>,
    /// Stock new-character creation tables, or why they are unavailable.
    starter: Result<new_character::StarterTables, String>,
}

impl CharacterValidation {
    fn save_file_tables(&self) -> io::Result<save_file::SaveFileTables<'_>> {
        Ok(save_file::SaveFileTables {
            stats: &self.stat_schema,
            skill_cap: self.experience.level_cap()?,
            items: &self.item_tables,
            derived: self.derived.as_ref(),
        })
    }

    fn read_owner_alignment(
        &self,
        archives: &mut DataSource,
    ) -> io::Result<OwnerAlignmentMetadata> {
        let width = self.owner_alignment_width.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "itemstatcost requires unique wire columns and a valid alignment row (ID 172)",
            )
        })?;
        let nosend = bootstrap::alignment_nosend(&read_excel(archives, "states.txt")?)?;
        Ok(OwnerAlignmentMetadata { width, nosend })
    }
}

pub struct PreparedCharacterTables {
    stat_cost: Table,
    skill_catalog: skill_catalog_bin::SkillCatalogSource,
    validation: Arc<CharacterValidation>,
    /// The item area's tables for admissions that restore and save their player item list
    /// through `item::Loot`.
    loot_data: Option<Arc<crate::item::ground::LootData>>,
}

impl CharacterAdmission {
    pub fn open(
        path: &Path,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
    ) -> io::Result<(JoinTicket, Self)> {
        Self::open_local(path, None, game_hash, game_token, archives, None)
    }

    pub(crate) fn open_with_difficulty(
        path: &Path,
        game_hash: u32,
        game_token: u16,
        difficulty: u8,
        archives: &mut DataSource,
    ) -> io::Result<(JoinTicket, Self)> {
        if difficulty >= 3 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid difficulty {difficulty}"),
            ));
        }
        let (ticket, mut admission) = Self::open_local(path, None, game_hash, game_token, archives, None)?;
        admission.difficulty = difficulty;
        Ok((ticket, admission))
    }

    pub fn open_with_snapshot(
        path: &Path,
        output: &Path,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
    ) -> io::Result<(JoinTicket, Self)> {
        Self::open_local(path, Some(output), game_hash, game_token, archives, None)
    }

    /// Host a LAN or open Battle.net game. JoinAct loads the uploaded save and each save trigger
    /// rebuilds it in memory.
    pub(crate) fn host_open_game(&mut self) -> io::Result<()> {
        if self.snapshot.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an open host game cannot be combined with a save output",
            ));
        }
        self.snapshot = Some(CharacterSnapshot::in_memory());
        self.open_host = true;
        Ok(())
    }

    /// Rewrite the configured save in place at every save trigger.
    pub(crate) fn persist_in_place(&mut self, path: &Path) -> io::Result<()> {
        if self.snapshot.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "in-place saves cannot be combined with a snapshot output",
            ));
        }
        let source = fs::File::open(path)?;
        self.snapshot = Some(CharacterSnapshot::open_in_place(path, &source)?);
        Ok(())
    }

    pub(crate) fn open_with_fresh_template(
        path: &Path,
        template_path: &Path,
        output: Option<&Path>,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: Option<PreparedRoomSpec>,
    ) -> io::Result<(JoinTicket, Self)> {
        if room.as_ref().is_some_and(|room| room.encounter.is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fresh character initialization requires a room without an encounter",
            ));
        }
        let source = fs::File::open(path)?;
        let fresh = read_save_with_layout(path, archives.kind(), || read_local_save(&source))?;
        let header = SaveHeader::parse(&fresh)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if fresh.len() != HEADER_LEN || header.status & NEW_CHARACTER_STATUS == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "fresh character initialization requires a header-only fresh save",
            ));
        }
        if header.status & DEAD_STATUS != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "fresh character source is marked dead",
            ));
        }

        let template_file = fs::File::open(template_path)?;
        let template = read_save_with_layout(template_path, archives.kind(), || {
            read_local_save(&template_file)
        })?;
        let (_, template) = CharacterSave::parse(template, game_hash, game_token)?;
        if template.class_id != header.class_id
            || template.is_expansion() != (header.status & EXPANSION_STATUS != 0)
            || template.level != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "fresh character template must be level 1 with matching class and expansion mode",
            ));
        }
        let tables = PreparedCharacterTables::read(archives)?;
        let bytes = tables.initialize_from_template(&fresh, template)?;
        let (ticket, save) = CharacterSave::parse(bytes, game_hash, game_token)?;
        let mut application = Self::from_tables(save, &tables, NORMAL_DIFFICULTY, None)?;
        application.initialized_from_template = true;
        if let Some(spec) = room {
            let layout = PreparedRoomLayout {
                spec,
                partition: None,
            };
            application.owner_room = Some(application.prepare_owner_room(archives, layout)?);
        }
        application.snapshot = Some(match output {
            Some(output) => CharacterSnapshot::open_with_template(
                path, &source, output, Some((template_path, &template_file)), archives.kind(),
            )?,
            // The first save replaces the header-only file in place.
            None => CharacterSnapshot::open_in_place(path, &source)?,
        });
        Ok((ticket, application))
    }

    pub(crate) fn open_with_prepared_room(
        path: &Path,
        snapshot: Option<&Path>,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
    ) -> io::Result<(JoinTicket, Self)> {
        let layout = PreparedRoomLayout {
            spec: room,
            partition: None,
        };
        Self::open_local(
            path,
            snapshot,
            game_hash,
            game_token,
            archives,
            Some(layout),
        )
    }

    pub(crate) fn configure_prepared_equipped_root(&mut self) -> io::Result<()> {
        let read_only = self.snapshot.is_none();
        let room = self
            .owner_room
            .as_mut()
            .filter(|room| {
                read_only
                    && room.prepared.single_room_neighborhood
                    && room.prepared.act.is_some()
                    && room.encounter_spec.is_none()
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared equipped root requires read-only scalar admission in a complete prepared single room without an encounter",
                )
            })?;
        if room.life_recurrence.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                EQUIPPED_ROOT_RECURRENCE_CONFLICT,
            ));
        }
        room.prepared_equipped_root = true;
        Ok(())
    }

    pub(crate) fn configure_prepared_owner_alignment_state(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<()> {
        PreparedOwnerRoom::configure_owner_alignment(
            self.owner_room.as_mut_slice(),
            &self.validation,
            archives,
        )
    }

    pub(crate) fn configure_prepared_owner_life_from_save(&mut self) -> io::Result<()> {
        let (encounter, life_from_save) = self
            .owner_room
            .as_mut()
            .filter(|room| room.prepared.single_room_neighborhood && room.prepared.act.is_some())
            .and_then(|room| {
                let encounter = room
                    .encounter_spec
                    .as_mut()
                    .filter(|encounter| encounter.target.is_none())?;
                Some((encounter, &mut room.owner_life_from_save))
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "saved owner life requires a prepared scalar encounter without a named target",
                )
            })?;
        let ValidatedCharacter { sections, items, .. } = self
            .slot
            .validate_load(&self.validation, self.difficulty, self.realm_ladder, true)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.detail))?;
        let life = items
            .as_ref()
            .filter(|_| self.validation.neutral_vital_stats)
            .and_then(|items| {
                let skills = self.slot.bootstrap.base_skill_levels(sections.skill_ranks);
                self.slot.plain_saved_vitals(
                    &skills,
                    &sections,
                    items,
                    &self.validation.stat_schema,
                    None,
                )
            })
            .filter(|saved| saved.restored_stamina_q8 != 0 && saved.status.is_some())
            .and_then(|saved| u16::try_from(saved.life_q8).ok())
            .and_then(NonZeroU16::new)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "saved owner life requires positive wire-representable Q8 life in a neutral Classic save",
                )
            })?;
        encounter.spec.initial_target_life_q8 = life;
        *life_from_save = true;
        Ok(())
    }

    /// Add an authored preset object to the complete prepared town room. The hosted game
    /// creates it on the first frame after the owner's load and runs its timers.
    pub(crate) fn configure_prepared_object(
        &mut self,
        archives: &mut DataSource,
        position: [i32; 2],
        unit_id: u32,
        class_id: u16,
        mode: i32,
    ) -> io::Result<()> {
        let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);
        let room = self
            .owner_room
            .as_ref()
            .filter(|room| room.prepared.single_room_neighborhood && room.prepared.act.is_some())
            .ok_or_else(|| {
                invalid("prepared object requires a complete prepared singleton and act".into())
            })?;
        if unit_id == u32::MAX || self.prepared_objects.iter().any(|spec| spec.unit_id == unit_id)
        {
            return Err(invalid(format!(
                "prepared object GUID {unit_id} is the missing-unit value or already used"
            )));
        }
        // Object initialization requires a mode below 8.
        if !(0..8).contains(&mode) {
            return Err(invalid(format!("prepared object mode {mode} is not in 0..8")));
        }
        let topology = &room.prepared.topology;
        let object_room = topology.room_at(position.map(i64::from));
        if object_room.is_none() || object_room != topology.room_at(room.entry) {
            return Err(invalid(format!(
                "prepared object at {position:?} is outside the owner's prepared room"
            )));
        }
        const OBJECTS: &str = r"data\global\excel\objects.bin";
        let member = archives
            .read_gameplay(OBJECTS)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("missing {OBJECTS}")))?;
        let class = crate::object_timers::hosted::ObjectClass::read(&member.bytes, class_id)
            .and_then(|class| class.check_supported().map(|()| class))
            .map_err(|error| invalid(error.to_string()))?;
        self.prepared_objects.push(hosted_world::PreparedObjectSpec {
            position,
            unit_id,
            class,
            mode,
        });
        Ok(())
    }

    pub(crate) fn configure_prepared_waypoint(
        &mut self,
        spec: PreparedWaypointSpec,
    ) -> io::Result<()> {
        if spec.unit_id.get() == u32::MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared waypoint GUID uses the missing-unit wire value",
            ));
        }
        let room = self
            .owner_room
            .as_mut()
            .filter(|room| room.prepared.single_room_neighborhood && room.prepared.act.is_some())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared waypoint requires a complete prepared singleton and act",
                )
            })?;
        if room.level_link.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared waypoint cannot be configured with a prepared level link",
            ));
        }
        let bytes = &self.slot.save.bytes;
        let town = self
            .validation
            .levels
            .starting_town(bytes, self.difficulty)?;
        let bit = town.waypoint.filter(|&bit| bit < 40).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared town requires a waypoint index in the saved mask",
            )
        })?;
        read_waypoints(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let history = read_waypoint_history(bytes, usize::from(self.difficulty))
            .filter(|history| history[0] == d2_gs::waypoints::HISTORY_MARKER)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "prepared waypoint requires a current waypoint history record",
                )
            })?;
        let placement = room
            .prepared
            .clear_room_placement(spec.position)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared waypoint must be on a clear wire-representable point in the prepared room",
                )
            })?;
        room.waypoint = Some(PreparedWaypoint::new(spec, placement, bit, history));
        Ok(())
    }

    pub(crate) fn open_with_prepared_idle_status(
        path: &Path,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        delay: NonZeroU64,
    ) -> io::Result<(JoinTicket, Self)> {
        if !room.single_room_neighborhood || room.act.is_none() || room.encounter.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared idle status requires a complete prepared singleton and act without an encounter",
            ));
        }
        let (ticket, mut application) =
            Self::open_with_prepared_room(path, None, game_hash, game_token, archives, room)?;
        application
            .owner_room
            .as_mut()
            .expect("prepared idle status has an owner room")
            .idle_status_delay = Some(delay);
        Ok((ticket, application))
    }

    pub(crate) fn configure_prepared_owner_life_recurrence(
        &mut self,
        first_delay: NonZeroU64,
        period: NonZeroU64,
        amount_q8: NonZeroU32,
    ) -> io::Result<()> {
        let room = self
            .owner_room
            .as_mut()
            .filter(|room| {
                self.snapshot.is_none()
                    && self.realm_ladder.is_none()
                    && self.slot.player.is_none()
                    && room.complete_neighborhood
                    && room.prepared.single_room_neighborhood
                    && room.prepared.act.is_some()
                    && room.encounter_spec.is_none()
                    && room.idle_status_delay.is_none()
                    && room.life_recurrence.is_none()
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared owner life recurrence requires an unloaded read-only scalar singleton with an act and no encounter or idle status",
                )
            })?;
        if room.prepared_equipped_root {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                EQUIPPED_ROOT_RECURRENCE_CONFLICT,
            ));
        }
        room.life_recurrence = Some(PreparedOwnerLifeRecurrence {
            first_delay,
            period,
            amount_q8,
        });
        Ok(())
    }

    pub(crate) fn configure_prepared_idle_experience(
        &mut self,
        frames: NonZeroU64,
        total: u32,
    ) -> io::Result<()> {
        let room = self
            .owner_room
            .as_mut()
            .filter(|room| {
                room.prepared.single_room_neighborhood
                    && room.prepared.act.is_some()
                    && room.encounter_spec.is_none()
                    && room.idle_status_delay.is_none()
            })
            .filter(|_| {
                self.snapshot
                    .as_ref()
                    .is_some_and(CharacterSnapshot::accepts_changes)
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared idle experience requires a complete prepared single room, act, and writable local snapshot",
                )
            })?;
        let candidate = PreparedEncounterRewardSpec {
            stat_id: EXPERIENCE_STAT,
            packed_value: total,
        };
        let bytes = &self.slot.save.bytes;
        let schema = &self.validation.stat_schema;
        let total = match candidate.prepare(bytes, schema) {
            Ok(TargetReward::Awaiting {
                live: Some(ServerMessage::AddExpDword(packet)),
                ..
            }) => Some(packet.amount),
            _ => None,
        };
        room.idle_experience = Some(PreparedIdleExperience { frames, total });
        Ok(())
    }

    pub(crate) fn open_with_prepared_encounter_target(
        path: &Path,
        snapshot: Option<&Path>,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        target: PreparedEncounterTargetSpec,
    ) -> io::Result<(JoinTicket, Self)> {
        let layout = PreparedRoomLayout {
            spec: room,
            partition: None,
        };
        Self::open_local_with_target(
            path,
            snapshot,
            game_hash,
            game_token,
            archives,
            Some(layout),
            Some(PreparedTargetOptions {
                target,
                reward: None,
                loot: None,
            }),
            false,
        )
    }

    pub(crate) fn open_with_prepared_encounter_reward(
        path: &Path,
        snapshot: &Path,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        target_and_reward: (PreparedEncounterTargetSpec, PreparedEncounterRewardSpec),
    ) -> io::Result<(JoinTicket, Self)> {
        let (target, reward) = target_and_reward;
        Self::open_local_with_target(
            path,
            Some(snapshot),
            game_hash,
            game_token,
            archives,
            Some(PreparedRoomLayout {
                spec: room,
                partition: None,
            }),
            Some(PreparedTargetOptions {
                target,
                reward: Some(reward),
                loot: None,
            }),
            false,
        )
    }

    pub(crate) fn open_with_prepared_encounter_loot(
        path: &Path,
        snapshot: &Path,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        target_loot_reward: (
            PreparedEncounterTargetSpec,
            PreparedEncounterLootSpec,
            Option<PreparedEncounterRewardSpec>,
        ),
    ) -> io::Result<(JoinTicket, Self)> {
        let (target, loot, reward) = target_loot_reward;
        Self::open_local_with_target(
            path,
            Some(snapshot),
            game_hash,
            game_token,
            archives,
            Some(PreparedRoomLayout {
                spec: room,
                partition: None,
            }),
            Some(PreparedTargetOptions {
                target,
                reward,
                loot: Some(loot),
            }),
            false,
        )
    }

    pub(crate) fn open_with_prepared_partition(
        path: &Path,
        snapshot: Option<&Path>,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        partition: &[[Range<usize>; 2]],
    ) -> io::Result<(JoinTicket, Self)> {
        let layout = PreparedRoomLayout {
            spec: room,
            partition: Some(partition),
        };
        Self::open_local(
            path,
            snapshot,
            game_hash,
            game_token,
            archives,
            Some(layout),
        )
    }

    pub(crate) fn open_with_prepared_partition_and_owner_alignment(
        path: &Path,
        snapshot: Option<&Path>,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        partition: &[[Range<usize>; 2]],
    ) -> io::Result<(JoinTicket, Self)> {
        let layout = PreparedRoomLayout {
            spec: room,
            partition: Some(partition),
        };
        Self::open_local_with_target(
            path,
            snapshot,
            game_hash,
            game_token,
            archives,
            Some(layout),
            None,
            true,
        )
    }

    fn open_local(
        path: &Path,
        snapshot: Option<&Path>,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        layout: Option<PreparedRoomLayout<'_>>,
    ) -> io::Result<(JoinTicket, Self)> {
        Self::open_local_with_target(
            path, snapshot, game_hash, game_token, archives, layout, None, false,
        )
    }

    fn open_local_with_target(
        path: &Path,
        snapshot: Option<&Path>,
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        layout: Option<PreparedRoomLayout<'_>>,
        target: Option<PreparedTargetOptions>,
        owner_alignment: bool,
    ) -> io::Result<(JoinTicket, Self)> {
        let source = fs::File::open(path)?;
        let bytes = read_save_with_layout(path, archives.kind(), || read_local_save(&source))?;
        let bytes = rewrite_old_save(bytes, archives)?;
        let (ticket, save) = CharacterSave::parse(bytes, game_hash, game_token)?;
        let mut application = Self::prepare(save, archives)?;
        if layout.is_none() {
            // Optional geometry only controls storage restoration. Admission still uses
            // the existing save validation when the geometry is unavailable.
            application.slot.backpack_grid = v96_storage::BackpackGrids::read(archives)
                .ok()
                .and_then(|grids| grids.for_class(application.slot.save.class_id));
        }
        let (target, reward, loot) = target.map_or((None, None, None), |options| {
            (Some(options.target), options.reward, options.loot)
        });
        if let Some(reward) = reward {
            application.target_reward = Some(reward.prepare(
                &application.slot.save.bytes,
                &application.validation.stat_schema,
            )?);
        }
        if let Some(layout) = layout {
            let encounter = layout.spec.encounter;
            if target.is_some()
                && (encounter.is_none()
                    || !layout.spec.single_room_neighborhood
                    || layout.partition.is_some())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared encounter target requires an encounter in a singleton room",
                ));
            }
            application.owner_room = Some(application.prepare_owner_room_with_alignment(
                archives,
                layout,
                owner_alignment,
            )?);
            if let Some(spec) = encounter {
                application.configure_encounter(spec, target)?;
            }
        } else {
            application.ordinary_act = Some(ordinary_act::ActOneBootstrap::new());
        }
        if let Some(loot) = loot {
            application.configure_loot(loot)?;
        }
        if let Some(output) = snapshot {
            application.snapshot = Some(CharacterSnapshot::open_with_template(
                path, &source, output, None, archives.kind(),
            )?);
        }
        Ok((ticket, application))
    }

    fn configure_encounter(
        &mut self,
        spec: PreparedEncounterSpec,
        target: Option<PreparedEncounterTargetSpec>,
    ) -> io::Result<()> {
        let room = self
            .owner_room
            .as_mut()
            .filter(|room| room.complete_neighborhood && room.prepared.act.is_some())
            .ok_or_else(|| {
                io::Error::other("authored encounter requires a complete prepared room and act")
            })?;
        room.encounter_spec = Some(PreparedOwnerEncounter::prepare(room, spec, target)?);
        Ok(())
    }

    fn configure_loot(&mut self, spec: PreparedEncounterLootSpec) -> io::Result<()> {
        let room = self
            .owner_room
            .as_mut()
            .expect("authored loot requires a prepared target room");
        let target = room
            .encounter_spec
            .and_then(|encounter| encounter.target)
            .expect("authored loot requires a prepared target");
        let (template, footprint) = AuthoredLootTemplate::prepare(
            spec.at(target.position),
            &self.validation.item_tables,
            Some(SCALAR_BAG_GRID),
        )?;
        room.target_loot = Some(TargetLoot::Awaiting {
            template,
            footprint,
        });
        Ok(())
    }

    pub(crate) fn configure_loot_sweep(&mut self, lifetime: NonZeroU64) -> io::Result<()> {
        let loot = self
            .owner_room
            .as_mut()
            .filter(|room| room.occupant.is_none())
            .and_then(|room| room.target_loot.as_mut());
        let Some(TargetLoot::Awaiting { template, .. }) = loot else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared loot sweep requires unadmitted scalar target loot",
            ));
        };
        template.configure_sweep(lifetime)
    }

    fn prepare_owner_room(
        &self,
        archives: &mut DataSource,
        layout: PreparedRoomLayout<'_>,
    ) -> io::Result<PreparedOwnerRoom> {
        self.prepare_owner_room_with_alignment(archives, layout, false)
    }

    fn prepare_owner_room_with_alignment(
        &self,
        archives: &mut DataSource,
        layout: PreparedRoomLayout<'_>,
        owner_alignment: bool,
    ) -> io::Result<PreparedOwnerRoom> {
        let PreparedRoomLayout { spec, partition } = layout;
        let complete_neighborhood = spec.single_room_neighborhood || partition.is_some();
        spec.validate_act_configuration(complete_neighborhood)?;
        let town = self
            .validation
            .levels
            .starting_town(&self.slot.save.bytes, self.difficulty)?;
        let entry = spec.entry;
        let prepared = Arc::new(PreparedRoom::read(
            archives,
            self.slot.save.is_expansion(),
            &town,
            spec,
            partition,
        )?);
        let mut room = PreparedOwnerRoom::new(prepared, entry, &town, complete_neighborhood)?;
        if owner_alignment {
            room.owner_alignment = Some(self.validation.read_owner_alignment(archives)?);
        }
        if partition.is_some() {
            let placement = room.resolve(&town)?;
            let width = placement
                .room
                .reveal()
                .encode()
                .len()
                .max(placement.room.hide().encode().len());
            let width = NonZeroUsize::new(width).expect("a room message includes an opcode");
            let limit = ApplicationLoad::queued_fixed_width_capacity(width);
            room.prepared
                .topology
                .validate_visibility_delta_limit(limit)?;
            self.slot.check_prepared_bootstrap(
                &self.validation,
                &room,
                &town,
                placement,
                self.difficulty,
                self.realm_ladder,
                self.quest_game,
            )?;
        }
        Ok(room)
    }

    pub(crate) fn configure_prepared_level_link(
        &mut self,
        archives: &mut DataSource,
        spec: PreparedLevelLinkSpec,
    ) -> io::Result<()> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let room = self
            .owner_room
            .as_mut()
            .filter(|room| room.prepared.single_room_neighborhood && room.prepared.act.is_some())
            .ok_or_else(|| {
                invalid("prepared level link requires a complete prepared singleton and act")
            })?;
        if room.level_link.is_some()
            || room.occupant.is_some()
            || room.waypoint.is_some()
            || room.target_loot.is_some()
        {
            return Err(invalid(
                "prepared level link requires an unused room without a waypoint or target loot",
            ));
        }
        let town = self
            .validation
            .levels
            .starting_town(&self.slot.save.bytes, self.difficulty)?;
        let level_id = u16::from(spec.level_id.get());
        if town.act != 0 || town.level_id == level_id {
            return Err(invalid(
                "prepared level link requires distinct Act I levels",
            ));
        }
        let preset = self.validation.levels.prepared_act_one_preset(level_id)?;
        let level = PreparedRoom::read_level(
            archives,
            self.slot.save.is_expansion(),
            level_id,
            preset,
            PreparedRoomSpec {
                variant: PreparedPresetVariant::Explicit(spec.slot),
                crop: spec.crop,
                tile_origin: spec.tile_origin,
                entry: spec.level_point.map(i64::from),
                blocking_mask: spec.blocking_mask,
                act: room.prepared.act,
                single_room_neighborhood: true,
                encounter: None,
            },
            None,
        )?;
        room.level_link = Some(PreparedLevelLink::new(
            &room.prepared,
            level,
            spec.town_point,
            spec.level_point,
        )?);
        Ok(())
    }

    fn prepare(save: CharacterSave, archives: &mut DataSource) -> io::Result<Self> {
        Self::from_tables(
            save,
            &PreparedCharacterTables::read(archives)?,
            NORMAL_DIFFICULTY,
            None,
        )
    }

    pub fn from_realm_mode_save(
        bytes: Vec<u8>,
        game_id: u16,
        expected_name: &str,
        expected_expansion: bool,
        expected_hardcore: bool,
        difficulty: u8,
        expected_ladder: bool,
        tables: &PreparedCharacterTables,
    ) -> io::Result<(JoinTicket, Self)> {
        let bytes = match tables.validation.rewrite_old_save(&bytes) {
            Some(rewritten) => rewritten.map_err(old_save::Refusal::into_io)?,
            None => bytes,
        };
        let (ticket, save) = CharacterSave::parse(bytes, 0, game_id)?;
        if !save.name.eq_ignore_ascii_case(expected_name.as_bytes())
            || save.is_expansion() != expected_expansion
            || save.is_hardcore() != expected_hardcore
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "realm vouch does not match the saved character name and mode",
            ));
        }
        Ok((
            ticket,
            Self::from_tables(save, tables, difficulty, Some(expected_ladder))?,
        ))
    }

    /// A client of an open game: the save it uploaded, checked against the game's settings
    /// and hosted in memory, so that each save trigger builds the save file for its 0xB3 parts.
    /// `Ok(Err(code))` is the 0xB4 refusal of the upload.
    pub fn from_network_save(
        save: &[u8],
        game: &crate::save_transfer::UploadGameSpec<'_>,
        tables: &PreparedCharacterTables,
    ) -> io::Result<Result<Self, u32>> {
        let parsed = match tables.validation.parse_upload(save, game) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Err(code)),
        };
        let Ok(mut admission) = Self::from_tables(parsed, tables, game.difficulty, None) else {
            return Ok(Err(d2_gs::system_error::code::BAD_HEADER));
        };
        admission.host_open_game()?;
        Ok(Ok(admission))
    }

    /// Build the open host's in-memory save from the character's live state.
    pub fn network_save(&mut self) -> io::Result<Option<Vec<u8>>> {
        Application::save_to_buffer(self)
    }

    pub fn saved_class_and_level(&self) -> (u8, u8) {
        (self.slot.save.class_id, self.slot.save.level)
    }

    pub fn load_for_peer(&mut self, unit_id: NonZeroU32) -> io::Result<ApplicationLoad> {
        self.slot.load(
            &self.validation,
            unit_id,
            None,
            self.difficulty,
            self.realm_ladder,
            self.owner_room.as_mut(),
            self.ordinary_act.as_mut(),
            None,
            &mut self.quest_game,
            self.carried.as_mut(),
        )
    }

    fn ready_owner(&self) -> Option<&PlacedOwner> {
        let player = self.slot.player.as_ref()?;
        let room = self.owner_room.as_ref()?;
        if !room.owner_ready(player) {
            return None;
        }
        room.occupant.as_ref()
    }

    /// Borrow the ready scalar owner's decoded items and the exact save their ranges index.
    fn ready_saved_items(&self) -> Option<(&SavedPlayerItems, &[u8])> {
        let items = self.ready_owner()?.saved_items.as_ref()?;
        Some((items, &self.slot.save.bytes))
    }

    pub fn apply_command(&mut self, command: &ClientMessage) {
        self.slot.apply_command(None, command);
    }

    pub fn realm_save_image(&self) -> Option<RealmSaveImage> {
        let player = self.slot.player.as_ref()?;
        Some(RealmSaveImage {
            hotkeys: player.bindings.image(),
            writer: Some(self.native_save_writer()),
            created_save: self.slot.created.then(|| self.slot.save.bytes.clone()),
        })
    }

    pub fn take_realm_save_image(&mut self) -> Option<RealmSaveImage> {
        let image = self.realm_save_image()?;
        self.take_player()?;
        Some(image)
    }

    /// The loaded character as the live world places it (`serve-realm --live-world`): the
    /// unplaced egress client of `unit_id`, the saved base stats (layer 0, no item modifiers,
    /// as `world::saved_character`), the difficulty's intro bank and the decoded player list.
    pub fn live_player(&self, unit_id: NonZeroU32) -> io::Result<live_world::LivePlayer> {
        let bytes = &self.slot.save.bytes;
        let schema = &self.validation.stat_schema;
        let stats = schema
            .inspect(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        let stat = |id| admitted_stat(&stats, id);
        let mut client = egress_client::owner_client(
            egress_client::OwnerIdentity {
                guid: unit_id.get(),
                class: self.slot.save.class_id,
                name: &self.slot.save.name,
                level: stat(save_file::STAT_LEVEL) as u8,
            },
            &stats,
            None,
            None,
            None,
        );
        // The hardcore flag in the save header.
        client.hardcore = self.slot.save.is_hardcore();
        let sections = CountedCharacterSections::parse(bytes, |id| schema.widths(id))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        let validated = read_validated_player_items(bytes, sections.items_offset, &self.validation.item_tables).ok();
        let hireling = self.slot.save.saved_hireling();
        let params = ItemListParams { mercenary: hireling.is_some(), expansion: self.slot.save.is_expansion() };
        let records = validated
            .as_ref()
            .and_then(|_| read_item_section_records(bytes, sections.items_offset, &params, &self.validation.item_tables).ok());
        let (hireling_items, golem) = records.as_ref().map(live_world::saved_expansion_items).unwrap_or_default();
        // Load the single permitted corpse's item list, including its trees and raw bytes.
        let corpse = records.as_ref().map(|sections| {
            sections.corpses.first().map(|body| (body.items.roots.iter().map(d2_save::item_save::ItemRecordTree::tree).collect(), bytes[body.items.bytes.clone()].to_vec()))
        });
        let skills = self
            .slot
            .bootstrap
            .base_skill_levels(sections.skill_ranks)
            .into_iter()
            .map(|entry| (i32::from(entry.skill), i32::from(entry.level)))
            .collect();
        let items = validated
            .map(|items| {
                let saved_list = bytes[items.inventory.clone()].to_vec();
                let records = items.records.into_iter().map(|record| record.item).collect();
                (records, saved_list)
            });
        // Assume a nonempty player item list requires an inventory refresh (0x48) before load
        // completion (0x04).
        client.refresh_inventory = items.as_ref().is_some_and(|(records, _): &(Vec<_>, _)| !records.is_empty());
        let banks = read_npc_introductions(bytes).ok();
        let bank = usize::from(self.difficulty);
        // Read both introduction buffers for this difficulty.
        let spoken = banks.as_ref().map_or(0, |banks| u64::from_le_bytes(banks.primary[bank]));
        let intro2 = banks.as_ref().map_or(0, |banks| u64::from_le_bytes(banks.secondary[bank]));
        if let Some(player) = &self.slot.player {
            client.other_scroll_bonus = crate::item::resistance_scroll::other_difficulties(&player.quest_records, bank);
        }
        // Signature 0x102 preserves all seven waypoint words. Otherwise start with zeroes. Always
        // enable the Rogue Encampment waypoint (bit 0).
        let mut waypoints = match read_waypoint_history(bytes, bank) {
            Some(history) if history[0] == d2_gs::waypoints::HISTORY_MARKER => history,
            _ => crate::world::object_ops::new_waypoints(),
        };
        waypoints[1] |= 1;
        Ok(live_world::LivePlayer {
            native_items: None,
            client,
            hands: Some(save_file::SavedHands::read(bytes)),
            strength: stat(0),
            dexterity: stat(2),
            vitality: stat(3),
            energy: stat(1),
            armor_class: stat(31),
            stat_points: stat(4),
            new_skills: stat(5),
            gold_bank: stat(save_file::STAT_GOLD_BANK),
            saved_stats: admitted_saved_stats(&stats),
            hotkeys: hotkeys::read_image(bytes).ok().map(|image| (*image, self.slot.bootstrap.skill_count())),
            spoken,
            intro2,
            items,
            gold: stat(GOLD_STAT),
            expansion: self.slot.save.is_expansion(),
            difficulty: self.difficulty,
            ladder: self.realm_ladder.unwrap_or(false),
            hireling,
            skills,
            golem,
            hireling_items,
            waypoints,
            created: self.slot.created,
            corpse,
            // JoinAct uses the act byte for the game's difficulty.
            act: self.saved_act(),
            quest_record: self
                .slot
                .player
                .as_ref()
                .map_or([0; 48], |player| player.quest_records[usize::from(self.difficulty)]),
        })
    }

    /// The save's act byte of the game's difficulty (`0` when unreadable): where JoinAct
    /// places the player.
    pub fn saved_act(&self) -> u8 {
        self.validation
            .levels
            .starting_town(&self.slot.save.bytes, self.difficulty)
            .map_or(0, |town| town.act)
    }

    /// A refused join sends 0xB4 before loading the saved act, so it must not create that act. A
    /// fresh header defers character creation to load time.
    pub fn load_will_be_refused(&self) -> bool {
        let save = &self.slot.save;
        if save.status & NEW_CHARACTER_STATUS != 0 && save.bytes.len() == HEADER_LEN {
            return false;
        }
        self.slot.player.is_none()
            && self
                .slot
                .validate_load(&self.validation, self.difficulty, self.realm_ladder, false)
                .is_err()
    }

    /// Position of the initial vitals in the load sequence.
    pub fn load_priming_at(&self) -> Option<usize> {
        self.slot.player.as_ref()?.load_priming_at
    }

    /// The live world's state of this character for the following saves.
    pub fn set_live_save(&mut self, save: live_world::LiveSave) {
        self.live_save = Some(save);
    }

    /// Save the live game's initial seed. Without a live world, retain the seed from the save.
    fn native_save_writer(&self) -> persistence::NativeSaveWriter {
        let writer = persistence::NativeSaveWriter::new(
            Arc::clone(&self.validation),
            save_file::GameSaveFacts {
                expansion: self.slot.save.is_expansion(),
                ladder: self.realm_ladder.unwrap_or(false),
                difficulty: self.difficulty,
                init_seed: self.live_save.as_ref().and_then(|live| live.init_seed),
                active_states: self.live_save.as_ref().map(|live| live.active_states).unwrap_or_default(),
                new_character: self.slot.created,
            },
        );
        if let Some(live) = &self.live_save {
            let mut writer = match &live.carried {
                Some((list, gold)) => writer.with_carried(list.clone(), *gold),
                None => writer,
            };
            for &(id, value) in &live.stats {
                writer = writer.with_stat(id, value);
            }
            if let Some(hands) = live.hands {
                writer = writer.with_hands(hands);
            }
            if let Some((difficulty, record)) = live.quests {
                writer = writer.with_quest_record(difficulty, record);
            }
            if let Some(intro) = live.intro {
                writer = writer.with_npc_intro(intro);
            }
            if let Some((difficulty, waypoints)) = live.waypoints {
                writer = writer.with_waypoints(difficulty, waypoints);
            }
            if let Some(pets) = &live.pets {
                writer = writer.with_pets(pets.clone());
            }
            if let Some(hotkeys) = live.hotkeys {
                writer = writer.with_hotkeys(hotkeys);
            }
            if let Some(skills) = &live.skills {
                writer = writer.with_skills(skills.clone());
            }
            if let Some(act) = live.act {
                writer = writer.with_act(act);
            }
            if live.died {
                writer = writer.with_died();
            }
            writer = writer.with_progression(live.progression);
            if let Some(corpse) = &live.corpse {
                writer = writer.with_corpse(corpse.clone());
            }
            return writer;
        }
        match self.carried.as_ref().and_then(|carried| carried.changed_list()) {
            Some((list, gold)) => writer.with_carried(list, gold),
            None => writer,
        }
    }

    fn earned_target_reward(&self) -> Option<PreparedEncounterRewardSpec> {
        let Some(TargetReward::Earned(reward)) = &self.target_reward else {
            return None;
        };
        self.defeated_owner_encounter()?;
        Some(*reward)
    }

    fn defeated_owner_encounter(&self) -> Option<&OwnerEncounter> {
        let owner = self.ready_owner()?;
        let encounter = owner.encounter.as_ref()?;
        matches!(
            encounter.state,
            OwnerEncounterState::Defeated | OwnerEncounterState::DefeatedWithdrawn
        )
        .then_some(encounter)
    }

    fn take_player(&mut self) -> Option<UnplacedPlayer> {
        let player = self.slot.player.take()?;
        if let Some(room) = &mut self.owner_room
            && room
                .occupant
                .as_ref()
                .is_some_and(|owner| owner.belongs_to(&player))
        {
            room.release();
        }
        Some(player)
    }

    fn from_tables(
        save: CharacterSave,
        tables: &PreparedCharacterTables,
        difficulty: u8,
        realm_ladder: Option<bool>,
    ) -> io::Result<Self> {
        let slot = tables.slot(save)?;
        Ok(Self {
            slot,
            initialized_from_template: false,
            validation: Arc::clone(&tables.validation),
            difficulty,
            realm_ladder,
            snapshot: None,
            owner_room: None,
            ordinary_act: None,
            quest_game: QuestGame::Off,
            target_reward: None,
            prepared_objects: Vec::new(),
            hosted_world: None,
            hosted_output: Vec::new(),
            egress_frames: None,
            quest_timers: Default::default(),
            carried: tables
                .loot_data
                .clone()
                .map(carried_items::CarriedItems::new),
            live_save: None,
            open_host: false,
        })
    }
}

enum PairedRoomProfile {
    Prepared,
    OwnerAlignment,
    GeneratedFloor,
}

impl PairedCharacterAdmission {
    pub fn open(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        let (authorized, application, _) =
            Self::open_with_stat_cost(paths, game_hash, game_token, archives)?;
        Ok((authorized, application))
    }

    fn open_with_stat_cost(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
    ) -> io::Result<([AuthorizedPeer; 2], Self, Table)> {
        let [primary, secondary] = paths;
        let files = [
            Handle::from_file(fs::File::open(primary)?)?,
            Handle::from_file(fs::File::open(secondary)?)?,
        ];
        if files[0] == files[1] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired character saves must be distinct files",
            ));
        }
        let mut contents = [Vec::new(), Vec::new()];
        for ((path, file), bytes) in paths.into_iter().zip(files).zip(&mut contents) {
            *bytes = read_save_with_layout(path, archives.kind(), || read_local_save(file.as_file()))?;
        }
        let [primary, secondary] = contents;
        let primary = rewrite_old_save(primary, archives)?;
        let secondary = rewrite_old_save(secondary, archives)?;
        let (primary_ticket, primary) = CharacterSave::parse(primary, game_hash, game_token)?;
        let (secondary_ticket, secondary) = CharacterSave::parse(secondary, game_hash, game_token)?;
        if primary.name.eq_ignore_ascii_case(&secondary.name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired character saves must have distinct names",
            ));
        }
        if primary.is_expansion() != secondary.is_expansion() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired character saves must use the same expansion mode",
            ));
        }
        if primary.is_hardcore() != secondary.is_hardcore() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired character saves must use the same Hardcore mode",
            ));
        }

        let authorized = [
            AuthorizedPeer {
                identity: PRIMARY_CHARACTER,
                ticket: primary_ticket,
            },
            AuthorizedPeer {
                identity: SECONDARY_CHARACTER,
                ticket: secondary_ticket,
            },
        ];
        let tables = PreparedCharacterTables::read(archives)?;
        let slots = [tables.slot(primary)?, tables.slot(secondary)?];
        Ok((
            authorized,
            Self {
                slots,
                validation: tables.validation,
                owner_rooms: None,
                saved_item_ids: SavedItemIds::default(),
                companion: None,
                room_visibility_limit: None,
                act_timer: None,
                visibility: PeerVisibility::default(),
                walk_rooms: None,
                roster: Default::default(),
                party: Default::default(),
                party_automap: Default::default(),
                trade: paired_trade::PairedTrade::new(paired_trade::DEFAULT_TICK_ORIGIN),
                overhead: overhead::Overhead::default(),
                public_chat: None,
                shared_encounter: None,
                room_latch: None,
                ground_item: None,
                quest_game: QuestGame::Off,
                persisted: [None, None],
                game_frame: 0,
                egress_frames: None,
                departure_removals: Vec::new(),
            },
            tables.stat_cost,
        ))
    }

    pub(crate) fn open_with_prepared_room(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        Self::open_prepared(
            paths, game_hash, game_token, archives, room, peer_entry, None, None, None,
        )
    }

    pub(crate) fn open_with_prepared_partition(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
        partition: &[[Range<usize>; 2]],
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        Self::open_prepared(
            paths,
            game_hash,
            game_token,
            archives,
            room,
            peer_entry,
            Some(partition),
            None,
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn open_with_prepared_target(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
        partition: Option<&[[Range<usize>; 2]]>,
        target: PreparedEncounterTargetSpec,
        actor_step: Option<PreparedActorStepSpec>,
        actor_cue: Option<PreparedActorCueSpec>,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        Self::open_prepared(
            paths,
            game_hash,
            game_token,
            archives,
            room,
            peer_entry,
            partition,
            Some(PreparedPairedEncounter::OwnerBound {
                target,
                actor_step,
                actor_cue,
            }),
            None,
        )
    }

    pub(crate) fn open_with_prepared_resident(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
        partition: Option<&[[Range<usize>; 2]]>,
        resident: PreparedResidentSpec,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        Self::open_prepared(
            paths,
            game_hash,
            game_token,
            archives,
            room,
            peer_entry,
            partition,
            Some(PreparedPairedEncounter::Resident(resident)),
            None,
        )
    }

    pub(crate) fn open_prepared(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
        partition: Option<&[[Range<usize>; 2]]>,
        encounter: Option<PreparedPairedEncounter>,
        latch: Option<PreparedRoomLatchSpec>,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        Self::open_prepared_profile(
            paths,
            game_hash,
            game_token,
            archives,
            room,
            peer_entry,
            partition,
            encounter,
            latch,
            PairedRoomProfile::Prepared,
        )
    }

    pub(crate) fn open_prepared_with_owner_alignment(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
        partition: Option<&[[Range<usize>; 2]]>,
        encounter: Option<PreparedPairedEncounter>,
        latch: Option<PreparedRoomLatchSpec>,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        Self::open_prepared_profile(
            paths,
            game_hash,
            game_token,
            archives,
            room,
            peer_entry,
            partition,
            encounter,
            latch,
            PairedRoomProfile::OwnerAlignment,
        )
    }

    pub(crate) fn open_with_generated_floor(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        Self::open_prepared_profile(
            paths,
            game_hash,
            game_token,
            archives,
            room,
            peer_entry,
            None,
            None,
            None,
            PairedRoomProfile::GeneratedFloor,
        )
    }

    pub(crate) fn open_with_ordinary_floor_walk(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        let (authorized, mut application) = Self::open_with_generated_floor(
            paths, game_hash, game_token, archives, room, peer_entry,
        )?;
        let rooms = application
            .owner_rooms
            .as_mut()
            .expect("generated floor has two seats");
        let classes = application.slots.each_ref().map(|slot| slot.save.class_id);
        let velocities = ordinary_walk::velocities(archives, classes)?;
        let collision = Arc::new(std::sync::Mutex::new(ordinary_walk::WalkCollision::new(
            &rooms[0].prepared.collision,
        )));
        for (seat, room) in rooms.iter_mut().enumerate() {
            room.ordinary_walk = Some(ordinary_walk::OrdinarySeat::prepare(
                &application.slots[seat],
                &application.validation,
                velocities[seat],
                Arc::clone(&collision),
                seat,
            )?);
        }
        Ok((authorized, application))
    }

    fn open_prepared_profile(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        room: PreparedRoomSpec,
        peer_entry: [i64; 2],
        partition: Option<&[[Range<usize>; 2]]>,
        encounter: Option<PreparedPairedEncounter>,
        latch: Option<PreparedRoomLatchSpec>,
        profile: PairedRoomProfile,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        let owner_alignment = matches!(profile, PairedRoomProfile::OwnerAlignment);
        let entry = room.entry;
        if entry == peer_entry {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired prepared characters require distinct entries",
            ));
        }
        let complete_neighborhood = room.single_room_neighborhood || partition.is_some();
        if owner_alignment && !complete_neighborhood {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "owner alignment state requires a complete prepared neighborhood and act",
            ));
        }
        if latch.is_some() && !complete_neighborhood {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared room latch requires a complete prepared neighborhood",
            ));
        }
        let (target_config, resident_config) = match (room.encounter, encounter) {
            (None, None) => (None, None),
            (
                Some(encounter),
                Some(PreparedPairedEncounter::OwnerBound {
                    target,
                    actor_step,
                    actor_cue,
                }),
            ) if complete_neighborhood => {
                (Some((encounter, target, actor_step, None, actor_cue)), None)
            }
            (
                Some(encounter),
                Some(PreparedPairedEncounter::OwnerBoundPatrol {
                    target,
                    patrol,
                    actor_cue,
                }),
            ) if complete_neighborhood => (
                Some((encounter, target, None, Some(patrol), actor_cue)),
                None,
            ),
            (None, Some(PreparedPairedEncounter::Resident(resident))) if complete_neighborhood => {
                (None, Some(resident))
            }
            (Some(_), None) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "authored encounter requires single-character admission",
                ));
            }
            (_, Some(PreparedPairedEncounter::Resident(_))) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "paired resident requires a complete prepared neighborhood without an owner-bound encounter",
                ));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "paired target requires an authored encounter and a complete prepared neighborhood",
                ));
            }
        };
        room.validate_act_configuration(complete_neighborhood)?;

        let (authorized, mut application, stat_cost) =
            Self::open_with_stat_cost(paths, game_hash, game_token, archives)?;
        let [primary, secondary] = &application.slots;
        let levels = &application.validation.levels;
        let first = levels.starting_town(&primary.save.bytes, NORMAL_DIFFICULTY)?;
        let second = levels.starting_town(&secondary.save.bytes, NORMAL_DIFFICULTY)?;
        if first.level_id != second.level_id || first.preset != second.preset {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired prepared characters must share the selected town preset",
            ));
        }

        let [mut first_room, mut second_room] =
            if matches!(profile, PairedRoomProfile::GeneratedFloor) {
                generated_floor::GeneratedSeat::prepare(
                    archives,
                    primary.save.is_expansion(),
                    [first, second],
                    room,
                    peer_entry,
                )?
            } else {
                let prepared = Arc::new(PreparedRoom::read(
                    archives,
                    primary.save.is_expansion(),
                    &first,
                    room,
                    partition,
                )?);
                [
                    PreparedOwnerRoom::new(
                        Arc::clone(&prepared),
                        entry,
                        &first,
                        complete_neighborhood,
                    )?,
                    PreparedOwnerRoom::new(prepared, peer_entry, &second, complete_neighborhood)
                        .map_err(|error| {
                            io::Error::new(error.kind(), format!("prepared peer entry: {error}"))
                        })?,
                ]
            };
        if owner_alignment {
            let metadata = application.validation.read_owner_alignment(archives)?;
            first_room.owner_alignment = Some(metadata);
            second_room.owner_alignment = Some(metadata);
        }
        if let Some((encounter, target, actor_step, patrol, actor_cue)) = target_config {
            let prepared = PreparedOwnerEncounter::prepare(&first_room, encounter, Some(target))?;
            let actor_room = first_room.resolve(&first)?.room;
            let actor_step = actor_step
                .map(|step| {
                    let target = prepared.target.expect("configured paired target");
                    PreparedActorStep::prepare(
                        step,
                        target.position,
                        actor_room,
                        &first_room.prepared.topology,
                    )
                })
                .transpose()?;
            let actor_cue = actor_cue
                .map(|cue| PreparedActorCue::prepare(&first_room.prepared, cue, target.unit_id))
                .transpose()?;
            let encounter = match patrol {
                Some(patrol) => paired_encounter::PairedEncounter::new_with_patrol(
                    actor_room, prepared, patrol, actor_cue,
                ),
                None => paired_encounter::PairedEncounter::new(
                    actor_room, prepared, actor_step, actor_cue,
                ),
            };
            application.shared_encounter = Some(PairedEncounter::OwnerBound(encounter));
        } else if let Some(resident) = resident_config {
            application.shared_encounter = Some(PairedEncounter::Resident(
                PairedRoomResident::prepare(&first_room.prepared, resident, &stat_cost)?,
            ));
        }
        if let Some(latch) = latch {
            let position = latch.position.map(i32::from);
            let placement = first_room
                .prepared
                .clear_room_placement(position)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "prepared room latch must be on a clear point in the prepared rooms",
                    )
                })?;
            let overlaps_owner = [entry, peer_entry].contains(&position.map(i64::from));
            let overlaps_actor = target_config.is_some_and(|(encounter, _, _, _, cue)| {
                encounter.actor_position == position
                    || cue.is_some_and(|cue| cue.marker_position == position)
            });
            let overlaps_resident =
                resident_config.is_some_and(|resident| resident.position == position);
            if overlaps_owner || overlaps_actor || overlaps_resident {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared room latch must not overlap a prepared unit",
                ));
            }
            application.room_latch = Some(RoomLatch::new(
                placement.room,
                placement.position,
                latch.unit_id,
                latch.class_id,
                latch.open_after,
                latch.animation_frames,
            )?);
        }
        if partition.is_some() {
            // The paired writer admits 128 replies per recipient per frame. A
            // replaced sibling can require a removal, an assignment, its roster
            // row and its current level.
            // An authored actor can send owner life and its own hit state.
            // A cue can add a marker update and cast alongside a committed move.
            let actor_records = match target_config {
                Some((_, _, step, patrol, cue)) => {
                    2 + usize::from(step.is_some() || patrol.is_some())
                        + 2 * usize::from(cue.is_some())
                }
                None => resident_config.map_or(0, |resident| {
                    1 + usize::from(resident.timed_state.is_some())
                }),
            };
            let latch_records = usize::from(application.room_latch.is_some());
            let assignment_suffix =
                2 * usize::from(application.validation.stat_schema.has_roster_level());
            let visibility_limit =
                MAX_PAIRED_FRAME_REPLIES - 2 - assignment_suffix - actor_records - latch_records;
            first_room
                .prepared
                .topology
                .validate_visibility_delta_limit(visibility_limit)?;
            application.room_visibility_limit = Some(visibility_limit);
            for (slot, room, town) in [
                (primary, &first_room, &first),
                (secondary, &second_room, &second),
            ] {
                slot.check_prepared_bootstrap(
                    &application.validation,
                    room,
                    town,
                    room.resolve(town)?,
                    NORMAL_DIFFICULTY,
                    None,
                    application.quest_game,
                )?;
            }
        }
        if complete_neighborhood {
            application.party_automap.prepare_items(
                archives,
                &application.slots,
                &application.validation,
            );
        }
        if complete_neighborhood && first_room.prepared.act.is_some() {
            // Use the same class-page geometry as ordinary v96 restoration.
            let grids = v96_storage::BackpackGrids::read(archives).unwrap_or_default();
            for slot in &mut application.slots {
                slot.backpack_grid = grids.for_class(slot.save.class_id);
            }
        }
        application.owner_rooms = Some([first_room, second_room]);
        Ok((authorized, application))
    }

    pub(crate) fn configure_prepared_owner_alignment_state(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<()> {
        let rooms = self.owner_rooms.as_mut_slice().as_flattened_mut();
        PreparedOwnerRoom::configure_owner_alignment(rooms, &self.validation, archives)
    }

    pub(crate) fn configure_prepared_resident_interaction(
        &mut self,
        radius: u16,
    ) -> io::Result<()> {
        let Some(PairedEncounter::Resident(resident)) = &mut self.shared_encounter else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident interaction requires a prepared resident",
            ));
        };
        if resident.interaction.is_some() || self.slots.iter().any(|slot| slot.player.is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident interaction must be configured once before admission",
            ));
        }
        resident.interaction = Some(PreparedResidentInteraction {
            radius,
            requests: [None; 2],
        });
        Ok(())
    }

    pub(crate) fn configure_prepared_resident_position_on_clear(&mut self) -> io::Result<()> {
        let Some(PairedEncounter::Resident(resident)) = &mut self.shared_encounter else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident position on clear requires a prepared resident",
            ));
        };
        if !resident.resident.has_timed_state() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident position on clear requires a timed state",
            ));
        }
        if resident.position_on_clear.is_some()
            || self.slots.iter().any(|slot| slot.player.is_some())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared resident position on clear must be configured once before admission",
            ));
        }
        resident.position_on_clear = Some(ResidentClearPositionCue::default());
        Ok(())
    }

    pub(crate) fn configure_latch_close(&mut self, delay: NonZeroU64) -> io::Result<()> {
        let latch = self.room_latch.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "prepared latch close requires a latch")
        })?;
        latch.configure_close(delay)
    }

    pub(crate) fn configure_latch_sound(
        &mut self,
        after: NonZeroU64,
        sound: u16,
    ) -> io::Result<()> {
        let latch = self.room_latch.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared latch sound requires a latch",
            )
        })?;
        latch.configure_sound(after, sound)
    }

    pub(crate) fn configure_prepared_companion(
        &mut self,
        spec: PreparedCompanionSpec,
    ) -> io::Result<()> {
        let seat = character_slot_index(spec.owner)?;
        let room = self.prepared_companion_room(seat)?;
        self.companion =
            PreparedCompanion::resolve(spec, seat, room, self.slots[seat].save.saved_hireling())?
                .map(PreparedCompanionAdmission::Descriptor);
        Ok(())
    }

    pub(crate) fn configure_prepared_saved_companion(
        &mut self,
        owner: PeerIdentity,
        position: [i32; 2],
        table: &str,
    ) -> io::Result<()> {
        let seat = character_slot_index(owner)?;
        let room = self.prepared_companion_room(seat)?;
        self.companion = Some(PreparedCompanionAdmission::from_saved_table(
            seat, room, position, table,
        )?);
        Ok(())
    }

    fn prepared_companion_room(&self, seat: usize) -> io::Result<&PreparedOwnerRoom> {
        let room = self
            .owner_rooms
            .as_ref()
            .map(|rooms| &rooms[seat])
            .filter(|room| room.complete_neighborhood && room.prepared.act.is_some())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "prepared companion requires a complete prepared paired game",
                )
            })?;
        if self.companion.is_some() || self.slots.iter().any(|slot| slot.player.is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared companion must be configured once before admission",
            ));
        }
        Ok(room)
    }

    pub(crate) fn configure_act_transition(
        &mut self,
        spec: PreparedActTransitionSpec,
    ) -> io::Result<()> {
        spec.validate()?;
        let Some([first, _]) = self.owner_rooms.as_ref().filter(|rooms| {
            rooms
                .iter()
                .all(|room| room.complete_neighborhood && room.prepared.act.is_some())
        }) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared act transition requires a complete prepared paired game",
            ));
        };
        if self.act_timer.is_some() || self.slots.iter().any(|slot| slot.player.is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared act transition must be configured once before admission",
            ));
        }
        let act = first
            .prepared
            .act
            .expect("complete prepared pair has an act");
        let transition = ActTimerTransition::new(act.timer(), spec);
        if transition.will_change()
            && let Some(limit) = self.room_visibility_limit
        {
            first
                .prepared
                .topology
                .validate_visibility_delta_limit(limit - 1)?;
        }
        self.act_timer = Some(transition);
        Ok(())
    }

    pub(crate) fn configure_ground_item(
        &mut self,
        spec: PreparedEncounterLootSpec,
    ) -> io::Result<()> {
        let (Some(PairedEncounter::OwnerBound(encounter)), Some(rooms)) =
            (&self.shared_encounter, &self.owner_rooms)
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared paired loot requires a prepared target",
            ));
        };
        if self.ground_item.is_some() || self.slots.iter().any(|slot| slot.player.is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared paired loot must be configured once before admission",
            ));
        }
        let placement = encounter.loot_placement();
        let (template, footprint) = AuthoredLootTemplate::prepare(
            spec.at(placement.position),
            &self.validation.item_tables,
            None,
        )?;
        if let Some(limit) = &mut self.room_visibility_limit {
            let timer_record = usize::from(
                self.act_timer
                    .as_ref()
                    .is_some_and(ActTimerTransition::will_change),
            );
            rooms[0]
                .prepared
                .topology
                .validate_visibility_delta_limit(*limit - 1 - timer_record)?;
            *limit -= 1;
        }
        self.ground_item = Some(paired_ground_item::PairedGroundItem::new(
            placement.room,
            template.start(),
            footprint,
        ));
        Ok(())
    }

    /// `--egress-frames`: route both seats' in-game output through the host's egress game.
    pub(crate) fn enable_egress_frames(&mut self, archives: &mut DataSource) -> io::Result<()> {
        if self.owner_rooms.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired egress frames require prepared rooms",
            ));
        }
        let mut regen = [None; 2];
        for (entry, slot) in regen.iter_mut().zip(&self.slots) {
            *entry = egress_client::class_mana_regen(archives, slot.save.class_id)?;
        }
        self.egress_frames = Some(regen);
        self.roster.defer_graceful_departure_events();
        Ok(())
    }

    /// Reveal each neighboring room with 0x07, then initialize the units already there except the
    /// entrant. Advertise a ready incumbent immediately after its room's reveal.
    fn insert_incumbent_init(&mut self, index: usize, peer: Peer, packets: &mut Vec<ServerMessage>) {
        let other = 1 - index;
        let Some(incumbent) = self.slots[other].player.as_ref().and_then(|player| player.peer)
        else {
            return;
        };
        if self.ready_seat(incumbent) != Some(other) {
            return;
        }
        let Some(rooms) = &self.owner_rooms else { return };
        if !Arc::ptr_eq(&rooms[0].prepared, &rooms[1].prepared) {
            return;
        }
        let snapshot = |seat: usize, peer: Peer| {
            let owner = rooms[seat].occupant.as_ref()?;
            let save = &self.slots[seat].save;
            let [x, y] = owner.placement.position;
            Some((
                PeerSnapshot {
                    peer,
                    unit_id: owner.unit_id,
                    name: &save.name,
                    class_id: save.class_id,
                    roster_level: self.slots[seat]
                        .player
                        .as_ref()
                        .and_then(|player| player.roster_level),
                    position: Position { x, y },
                },
                owner.placement.room,
            ))
        };
        let (Some((entrant, _)), Some((subject, subject_room))) =
            (snapshot(index, peer), snapshot(other, incumbent))
        else {
            return;
        };
        let reveal = subject_room.reveal().encode();
        let Some(at) = packets
            .iter()
            .position(|message| message.encode() == reveal)
        else {
            return;
        };
        let mut init = subject.assignment_messages(entrant, &self.party);
        // A reveal includes the current mode even when the walk began before this load.
        if let Some(mode) = rooms[other].current_walk_mode() {
            init.extend(mode.message(subject.unit_id.get(), subject.position));
        }
        self.visibility.mark_advertised(index, peer, subject);
        packets.splice(at + 1..at + 1, init);
    }

    /// Rewrite each seat's save on periodic saves, leave, disconnect, timeout and stop, matching
    /// single-character `--persist`.
    pub(crate) fn persist_in_place(&mut self, paths: [&Path; 2]) -> io::Result<()> {
        if self.slots.iter().any(|slot| slot.player.is_some())
            || self.persisted.iter().any(Option::is_some)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired in-place saves must be configured once before admission",
            ));
        }
        self.persisted = CharacterSnapshot::open_in_place_pair(paths)?.map(Some);
        Ok(())
    }

    /// Write this seat's character in place. Reload the slot after a terminal write so the next
    /// join uses the persisted state.
    fn write_persisted_save(&mut self, index: usize, peer: Peer, terminal: bool) -> io::Result<()> {
        let Some(snapshot) = &mut self.persisted[index] else {
            return Ok(());
        };
        let slot = &mut self.slots[index];
        let Some(player) = slot.player.as_ref().filter(|player| player.peer == Some(peer))
        else {
            return Ok(());
        };
        let mut writer = persistence::NativeSaveWriter::new(
            Arc::clone(&self.validation),
            save_file::GameSaveFacts {
                expansion: slot.save.is_expansion(),
                ladder: false,
                difficulty: NORMAL_DIFFICULTY,
                init_seed: None,
                new_character: slot.created,
                active_states: Default::default(),
            },
        );
        if let Some(gold) = self.trade.gold(index) {
            writer = writer.with_stat(GOLD_STAT, gold as i32);
        }
        snapshot.set_native_writer(writer);
        snapshot.write(&slot.save.bytes, &player.bindings)?;
        if let Some(written) = snapshot.take_written()
            && terminal
        {
            let (_, save) = CharacterSave::parse(written, 0, 0)?;
            slot.save = save;
        }
        Ok(())
    }

    pub(crate) fn configure_ground_snapshot(&mut self, output: &Path, kind: DataKind, inputs: [&Path; 2]) -> io::Result<()> {
        let Some(item) = self
            .ground_item
            .as_mut()
            .filter(|_| self.slots.iter().all(|slot| slot.player.is_none()))
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired pickup snapshot requires configured loot before admission",
            ));
        };
        item.configure_snapshot(output, kind, inputs)
    }

    /// The account of each seat that the join, graceful leave and watchdog events name.
    pub(crate) fn configure_event_accounts(&mut self, accounts: [&[u8]; 2]) -> io::Result<()> {
        if !self
            .owner_rooms
            .as_ref()
            .is_some_and(|rooms| rooms.iter().all(|room| room.complete_neighborhood))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared event accounts require a complete prepared paired game",
            ));
        }
        Self::validate_event_accounts(accounts)?;
        self.roster.configure_event_accounts(accounts.map(|account| {
            let mut field = [0; 16];
            field[..account.len()].copy_from_slice(account);
            field
        }));
        Ok(())
    }

    pub(crate) fn validate_event_accounts(accounts: [&[u8]; 2]) -> io::Result<()> {
        if accounts.into_iter().any(|account| {
            account.is_empty()
                || account.len() >= 16
                || account.iter().any(|byte| !(b' '..=b'~').contains(byte))
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared event accounts must contain 1 to 15 printable ASCII bytes",
            ));
        }
        Ok(())
    }

    fn ready_seat(&self, peer: Peer) -> Option<usize> {
        let index = character_slot_index(peer.identity).ok()?;
        let player = self.slots[index].player.as_ref()?;
        let room = &self.owner_rooms.as_ref()?[index];
        if let Some(world) = &self.walk_rooms {
            return world.ready(index, peer, player, room).then_some(index);
        }
        if let Some(world) = &room.generated_floor {
            return world.ready(room, player, peer).then_some(index);
        }
        (player.peer == Some(peer) && room.owner_ready(player)).then_some(index)
    }

    /// The placed owners as the trade code reads their units. `level` and the saved gold
    /// are the loaded save's; a trade's gold change is the trade's own record.
    fn traders<'a>(
        slots: &'a [CharacterSlot; 2],
        owner_rooms: Option<&[PreparedOwnerRoom; 2]>,
        validation: &CharacterValidation,
    ) -> [Option<paired_trade::Trader<'a>>; 2] {
        let Some(rooms) = owner_rooms else {
            return [None, None];
        };
        std::array::from_fn(|index| {
            let slot = &slots[index];
            let player = slot.player.as_ref()?;
            let peer = player.peer?;
            let owner = rooms[index].occupant.as_ref()?;
            let stats = validation.stat_schema.inspect(&slot.save.bytes).ok()?;
            let saved_gold = admitted_stat(&stats, GOLD_STAT) as u32;
            let level = admitted_stat(&stats, save_file::STAT_LEVEL) as u32;
            Some(paired_trade::Trader {
                peer,
                unit_id: player.unit_id.get(),
                name: &slot.save.name,
                level,
                saved_gold,
                position: owner.placement.position,
                area: owner.placement.room.area,
                busy: false,
            })
        })
    }

    fn public_chat_message(&self, sender: Peer, command: &c2s::Chat) -> Option<s2c::Chat> {
        // Only the ordinary, untargeted client form reaches the public channel.
        if command.chat_type != 1
            || !command.target.is_empty()
            || !command.extra.is_empty()
            || !(1..256).contains(&command.message.len())
            || command.message.iter().any(|&byte| matches!(byte, 0 | 0xff))
        {
            return None;
        }
        let slot = &self.slots[self.ready_seat(sender)?];
        let level = slot.player.as_ref()?.roster_level?;
        Some(s2c::Chat {
            chat_type: 1,
            language: command.language,
            // The codec's unit-type field is the chat subtype in this form.
            unit_type: 2,
            unit_id: 0,
            message_color: 0,
            name_color: level as u8,
            name: slot.save.name.clone(),
            message: command.message.clone(),
        })
    }

    fn visible_walk_resident(
        &self,
        index: usize,
        peer: Peer,
        frame: u32,
    ) -> Option<ResidentWalkView> {
        const MAX_AXIS_DISTANCE: u16 = 50;

        let Some(PairedEncounter::Resident(resident)) = &self.shared_encounter else {
            return None;
        };
        let owner_room = &self.owner_rooms.as_ref()?[index];
        let owner = owner_room.occupant.as_ref()?.placement;
        let identity = resident.resident.identity();
        let [x, y] = resident.position;
        // Both rooms in the prepared level belong to the same act.
        if owner.room.area != identity.room.area
            || !room_in_view(&owner_room.prepared.topology, owner.room, identity.room)
            || owner.position[0].abs_diff(x) > MAX_AXIS_DISTANCE
            || owner.position[1].abs_diff(y) > MAX_AXIS_DISTANCE
        {
            return None;
        }

        Some(ResidentWalkView {
            target: ResidentWalkTarget {
                unit_id: identity.unit_id,
                publication: resident.resident.walk_publication(peer, frame)?,
            },
            placement: RoomPlacement {
                room: identity.room,
                position: resident.position,
            },
        })
    }

    fn move_ready_owner(
        &mut self,
        peer: Peer,
        frame: u32,
        walks: impl IntoIterator<Item = ReadyOwnerWalk>,
    ) {
        let Some(index) = self.ready_seat(peer) else {
            return;
        };
        let resident = self.visible_walk_resident(index, peer, frame);
        let blocked_point = self.room_latch.as_ref().and_then(RoomLatch::blocked_point);
        let door = match &self.shared_encounter {
            Some(PairedEncounter::TimedDoor(door)) => Some(door),
            _ => None,
        };
        let rooms = self.owner_rooms.as_mut().expect("ready owner has a room");
        let room = &mut rooms[index];
        if room.ordinary_walk.is_some() {
            return;
        }
        if let Some(target) = room.advance_movement(
            walks.into_iter().map(OwnerMovementInput::Walk),
            resident,
            blocked_point,
            door,
        ) {
            room.occupant
                .as_mut()
                .expect("ready room has an owner")
                .target_walk_step = Some((frame, target));
        }
    }

    fn ready_party_member(&self, peer: Peer) -> Option<party::Member> {
        let player = self.slots[self.ready_seat(peer)?].player.as_ref()?;
        Some(party::Member {
            peer,
            unit_id: player.unit_id,
            level: player.roster_level?,
        })
    }

    fn ready_party_pair(
        &self,
        source: Peer,
        published_other: Option<(Peer, u32)>,
    ) -> Option<(party::Member, party::Member)> {
        let (other, unit_id) = published_other?;
        let author = self.ready_party_member(source)?;
        let other = self.ready_party_member(other)?;
        (other.unit_id.get() == unit_id).then_some((author, other))
    }
}

fn character_slot_index(identity: PeerIdentity) -> io::Result<usize> {
    match identity {
        PRIMARY_CHARACTER => Ok(0),
        SECONDARY_CHARACTER => Ok(1),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown paired character identity",
        )),
    }
}

impl CharacterSave {
    fn parse(bytes: Vec<u8>, game_hash: u32, game_token: u16) -> io::Result<(JoinTicket, Self)> {
        let header = SaveHeader::parse(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let (max_class_id, mode) = if header.status & EXPANSION_STATUS != 0 {
            (MAX_EXPANSION_CLASS_ID, "expansion")
        } else {
            (MAX_CLASSIC_CLASS_ID, "Classic")
        };
        if header.class_id > max_class_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid {mode} character class"),
            ));
        }
        let ticket = JoinTicket::for_saved_character(game_hash, game_token, &header)?;
        let save = Self {
            name: header.name.to_vec(),
            class_id: header.class_id,
            level: header.level,
            status: header.status,
            progression: header.progression,
            selected_skills: header.selected_skills,
            bytes,
        };
        Ok((ticket, save))
    }

    fn is_hardcore(&self) -> bool {
        self.status & HARDCORE_STATUS != 0
    }

    fn is_expansion(&self) -> bool {
        self.status & EXPANSION_STATUS != 0
    }

    fn saved_hireling(&self) -> Option<SavedHireling> {
        // The retained save is immutable and its header was checked when the pair opened.
        SaveHeader::parse(&self.bytes)
            .expect("retained paired save has a v96 header")
            .hireling
    }
}

fn read_local_save(source: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // Read a sentinel byte so an overlong file can never be admitted as a prefix.
    source
        .take((LOCAL_SAVE_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LOCAL_SAVE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("local character save exceeds {LOCAL_SAVE_LIMIT} bytes"),
        ));
    }
    Ok(bytes)
}

impl CharacterValidation {
    /// Resolve the candidate before any consumer selects the saved item lists. Only a
    /// checked header can be resealed here. The original file stays untouched.
    fn resolve_hireling(&self, save: &mut CharacterSave) {
        if save.status & NEW_CHARACTER_STATUS == 0
            && discard_unknown_hireling(&mut save.bytes, self.hirelings.as_ref())
        {
            let sum = d2_save::save_header::checksum(&save.bytes);
            save.bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        }
    }

    fn parse_upload(
        &self,
        save: &[u8],
        game: &crate::save_transfer::UploadGameSpec<'_>,
    ) -> Result<CharacterSave, u32> {
        crate::save_transfer::validate_network_save_header(save, game)?;
        let bytes = match self.rewrite_old_save(save) {
            Some(rewritten) => rewritten.map_err(|refusal| refusal.code)?,
            None => save.to_vec(),
        };
        CharacterSave::parse(bytes, 0, 0)
            .map(|(_, save)| save)
            .map_err(|_| d2_gs::system_error::code::BAD_HEADER)
    }

    /// A save of versions 0x5C to 0x5F rewritten as a version-96 save; none for other saves.
    fn rewrite_old_save(&self, bytes: &[u8]) -> Option<Result<Vec<u8>, old_save::Refusal>> {
        if !old_save::is_rewritten_version(bytes) {
            return None;
        }
        Some(match &self.old_saves {
            Some(old_saves) => old_save::rewrite(bytes, old_saves, &self.item_tables, self.hirelings.as_ref()),
            None => Err(old_save::Refusal { code: old_save::refusal::HEADER, reason: "the data has no tables to read older saves".into() }),
        })
    }
}

#[cfg(test)]
impl PreparedCharacterTables {

    /// The save-form item decoder tables (`item::affix_tests` decodes generated items with them).
    pub(crate) fn item_save_tables(&self) -> &ItemSaveTables {
        &self.validation.item_tables
    }
}

impl PreparedCharacterTables {
    /// Rewrite a loaded save with live items and gold via [`save_file::write_with_carried`].
    #[cfg(test)]
    pub(crate) fn write_with_carried(&self, save: &[u8], expansion: bool, carried: &[u8], gold: i32, time32: i32) -> io::Result<Vec<u8>> {
        let game = save_file::GameSaveFacts { expansion, ladder: false, difficulty: 0, init_seed: None, new_character: false, active_states: Default::default() };
        save_file::write_with_carried(save, &self.validation.save_file_tables()?, &game, carried, gold, time32)
    }

    /// [`Self::write_with_carried`] with the given saved stats (`(stat, value)`, parameter 0).
    #[cfg(test)]
    pub(crate) fn write_with_carried_and_stats(&self, save: &[u8], expansion: bool, carried: &[u8], stats: &[(u32, i32)]) -> io::Result<Vec<u8>> {
        let game = save_file::GameSaveFacts { expansion, ladder: false, difficulty: 0, init_seed: None, new_character: false, active_states: Default::default() };
        save_file::write_with_carried_and_stats(save, &self.validation.save_file_tables()?, &game, carried, stats)
    }

    /// A named level-one save of `class` with empty item lists
    /// (`d2_save::save_sections::initialize_empty_v96_save`).
    #[cfg(test)]
    pub(crate) fn empty_save(&self, name: &str, class: u8, expansion: bool) -> io::Result<Vec<u8>> {
        let level = d2_save::save_sections::CharStat { id: save_file::STAT_LEVEL, param: 0, value: 1 };
        self.empty_save_with_stats(name, class, expansion, &[level])
    }

    /// An empty inventory and the supplied character stats for host fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn empty_save_with_stats(&self, name: &str, class: u8, expansion: bool, stats: &[d2_save::save_sections::CharStat]) -> io::Result<Vec<u8>> {
        let mut header = vec![0; HEADER_LEN];
        header[0..4].copy_from_slice(&0xaa55_aa55_u32.to_le_bytes());
        header[4..8].copy_from_slice(&0x60_u32.to_le_bytes());
        header[0x14..0x14 + name.len()].copy_from_slice(name.as_bytes());
        header[0x24] = 0x01 | if expansion { 0x20 } else { 0 };
        header[0x28] = class;
        header[0x2b] = 1;
        header[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        let sum = d2_save::save_header::checksum(&header);
        header[12..16].copy_from_slice(&sum.to_le_bytes());
        let mut save = d2_save::save_sections::initialize_empty_v96_save(&header, stats, &[0; d2_save::save_sections::SKILL_COUNT], |id| {
            self.validation.stat_schema.widths(id)
        })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let size = save.len() as u32;
        save[8..12].copy_from_slice(&size.to_le_bytes());
        save[12..16].fill(0);
        let sum = d2_save::save_header::checksum(&save);
        save[12..16].copy_from_slice(&sum.to_le_bytes());
        Ok(save)
    }

    /// The player item records of a save, decoded by the d2hero reader.
    #[cfg(test)]
    pub(crate) fn player_items(&self, save: &[u8]) -> io::Result<(std::ops::Range<usize>, Vec<d2_items::item_codec::Item>)> {
        let widths = |id| self.validation.stat_schema.widths(id);
        let sections = CountedCharacterSections::parse(save, widths).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        let items = d2_save::item_save::read_validated_player_items(save, sections.items_offset, &self.validation.item_tables)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))?;
        Ok((items.inventory.clone(), items.records.into_iter().map(|record| record.item).collect()))
    }
}

impl PreparedCharacterTables {
    pub fn read(archives: &mut DataSource) -> io::Result<Self> {
        let (stat_cost, stat_encodings) = stat_cost_bin::read_for_admission(archives)?;
        // Keep the opt-in proof from this same table without changing default admission.
        let owner_alignment_width = bootstrap::qualified_alignment_width(&stat_cost);
        let neutral_vital_stats =
            stat_encodings.saved_vitals.is_some() && has_neutral_vital_stats(&stat_cost);
        let stat_schema = SavedStatSchema::from_admission_table(&stat_cost, stat_encodings)?;
        let item_types = read_excel(archives, "itemtypes.txt")?;
        let weapons = read_excel(archives, "weapons.txt")?;
        let armor = read_excel(archives, "armor.txt")?;
        let misc = read_excel(archives, "misc.txt")?;
        let item_tables =
            ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let max_stamina_shift = stat_cost
            .rows
            .iter()
            .find(|row| stat_cost.get(row, "ID").trim() == "11")
            .and_then(|row| u32::try_from(stat_cost.int(row, "ValShift")).ok());
        let derived = max_stamina_shift.and_then(|max_stamina_shift| {
            Some(save_file::DerivedSaveTables {
                appearance: appearance::AppearanceTable::from_archives(
                    archives,
                    &item_types,
                    &weapons,
                    &armor,
                    &misc,
                )
                .ok()?,
                max_stamina_shift,
            })
        });
        let starter = new_character::StarterTables::read(
            archives,
            &item_types,
            &weapons,
            &armor,
            &misc,
            item_tables.stat_id("item_singleskill"),
        );
        Ok(Self {
            stat_cost,
            skill_catalog: skill_catalog_bin::read(archives)?,
            validation: Arc::new(CharacterValidation {
                experience: experience_bin::read(archives)?,
                stat_schema,
                owner_alignment_width,
                neutral_vital_stats,
                item_tables,
                levels: LevelTable::read(archives)?,
                derived,
                starter,
                hirelings: read_hirelings(archives)?,
                old_saves: old_save::OldSaveTables::read(archives).ok(),
            }),
            loot_data: None,
        })
    }

    /// Restore, send and save the player item list of admissions from these tables through
    /// the item area (`item::Loot`), with its tables from the same archives.
    pub fn with_carried_items(mut self, archives: &mut DataSource) -> io::Result<Self> {
        self.loot_data = Some(Arc::new(crate::item::ground::LootData::load(archives)?));
        Ok(self)
    }

    fn initialize_from_template(
        &self,
        fresh: &[u8],
        template: CharacterSave,
    ) -> io::Result<Vec<u8>> {
        let template = self.slot(template)?;
        let ValidatedCharacter { sections, .. } = template
            .validate_load(&self.validation, NORMAL_DIFFICULTY, None, false)
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("fresh character template: {}", error.detail),
                )
            })?;
        let skill_ranks: &[u8; SKILL_COUNT] = sections.skill_ranks.try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "fresh character template must have exactly 30 saved skill ranks",
            )
        })?;
        let mut stats = sections.stats;
        for stat in &mut stats {
            if stat.id == stat_cost_bin::ROSTER_LEVEL_STAT && (stat.param != 0 || stat.value != 1) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "fresh character template has an incompatible saved level stat",
                ));
            }
            if stat.id == EXPERIENCE_STAT {
                stat.value = 0;
            }
        }
        let bytes = initialize_empty_v96_save(fresh, &stats, skill_ranks, |id| {
            self.validation.stat_schema.widths(id)
        })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if bytes.len() > LOCAL_SAVE_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "initialized fresh character exceeds the local save size limit",
            ));
        }
        Ok(bytes)
    }

    fn slot(&self, mut save: CharacterSave) -> io::Result<CharacterSlot> {
        self.validation.resolve_hireling(&mut save);
        let bootstrap = self
            .skill_catalog
            .bootstrap(&self.stat_cost, save.class_id, || {
                self.validation.experience.level_cap()
            })?;
        Ok(CharacterSlot {
            save,
            bootstrap,
            backpack_grid: None,
            player: None,
            created: false,
        })
    }
}

fn has_neutral_vital_stats(table: &Table) -> bool {
    // The authored input has no operations, minimums, or callbacks. The current
    // compiled-table projection lacks those cells and cannot prove that profile.
    ["op", "fmin", "fcallback"].into_iter().all(|column| {
        let Some(index) = table.col(column) else {
            return false;
        };
        table
            .header
            .iter()
            .filter(|header| header.eq_ignore_ascii_case(column))
            .count()
            == 1
            && table.rows.iter().all(|row| {
                row.get(index)
                    .is_some_and(|cell| cell.trim().bytes().all(|byte| byte == b'0'))
            })
    })
}

#[derive(Clone, Copy)]
struct PlainSavedVitals {
    status: Option<OwnerVitals>,
    life_q8: u32,
    max_life_q8: u32,
    restored_stamina_q8: u32,
}

struct ValidatedCharacter<'a> {
    sections: CountedCharacterSections<'a>,
    items: Option<SavedPlayerItems>,
    quest_records: v96_storage::QuestRecords,
    npc_introductions: NpcIntroductions,
}

struct CharacterLoadRefusal {
    error_code: u32,
    detail: String,
}

impl CharacterLoadRefusal {
    fn new(error_code: u32, detail: impl Into<String>) -> Self {
        Self {
            error_code,
            detail: detail.into(),
        }
    }
}

fn clear_invalid_gold(
    stats: &mut [d2_save::save_sections::CharStat],
    schema: &SavedStatSchema,
) -> bool {
    // A long stat stream can write the same key repeatedly. Clear only its final
    // layer-zero write, preserving earlier writes, other layers and section offsets.
    let value = |stat: &d2_save::save_sections::CharStat| {
        match schema.csv_encoding(stat.id) {
            Some((bits, _, true)) if bits < 32 => {
                let shift = 32 - bits;
                ((stat.value << shift) as i32) >> shift
            }
            _ => stat.value as i32,
        }
    };
    let level = stats
        .iter()
        .rfind(|word| word.id == save_file::STAT_LEVEL && word.param as u16 == 0)
        .map_or(0, value);
    let mut changed = false;
    for (id, limit) in [
        (save_file::STAT_GOLD, i64::from(level) * 10_000),
        (save_file::STAT_GOLD_BANK, i64::from(save_file::STASH_GOLD_LIMIT)),
    ] {
        if let Some(word) = stats
            .iter_mut()
            .rfind(|word| word.id == id && word.param as u16 == 0)
            && !(0..=limit).contains(&i64::from(value(word)))
        {
            word.value = 0;
            changed = true;
        }
    }
    changed
}

impl CharacterSlot {
    /// Create and link the player, grant starter items and skills, then replace the header with a
    /// full save. The live world runs [`crate::quest::session::created_player_join_game`] at join.
    fn create_new_character(
        &mut self,
        validation: &CharacterValidation,
        difficulty: u8,
        ordinary_act: Option<&mut ordinary_act::ActOneBootstrap>,
    ) -> io::Result<()> {
        let starter = validation.starter.as_ref().map_err(|error| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("new-character tables are unavailable: {error}"),
            )
        })?;
        let mut local;
        let rng = match ordinary_act {
            Some(act) => act.link_new_character(),
            None => {
                local = GameRng::create(FORCED_SEED_SENTINEL, &mut HostClock);
                let player = local.create_unit(UnitType::Player);
                local.link_player(player.guid);
                &mut local
            }
        };
        let state = new_character::create(
            new_character::NewCharacter {
                fresh: &self.save.bytes,
                tables: starter,
                items: &validation.item_tables,
            },
            rng,
        )?;
        let tables = validation.save_file_tables()?;
        let map_seed = rng.map_seed();
        let game = save_file::GameSaveFacts {
            expansion: self.save.is_expansion(),
            ladder: false,
            difficulty,
            init_seed: Some(map_seed),
            new_character: true,
            active_states: Default::default(),
        };
        // A new player has creation time zero and no previous save time.
        let bytes = state.write(&tables, &game, map_seed, 0)?;
        let (_, save) = CharacterSave::parse(bytes, 0, 0)?;
        self.save = save;
        self.created = true;
        Ok(())
    }

    /// Clear out-of-range hotkey and hand item indices (GUID -1, saved index 0). Reset carried
    /// gold above `level * 10000` and invalid stash balances to zero. Leave refused saves for
    /// `validate_load`.
    fn normalize_loaded_save(&mut self, validation: &CharacterValidation) -> io::Result<()> {
        use d2_save::save_sections::{STATS_OFFSET, encode_stats};

        let bytes = &mut self.save.bytes;
        if bytes.len() <= HEADER_LEN {
            return Ok(());
        }
        let widths = |id| validation.stat_schema.widths(id);
        let (carried, mut stats, stats_end) = {
            let Ok(sections) = CountedCharacterSections::parse(bytes, widths) else {
                return Ok(());
            };
            let Ok(items) = read_validated_player_items(
                bytes,
                sections.items_offset,
                &validation.item_tables,
            ) else {
                return Ok(());
            };
            // Item indices count only roots in the player list.
            let carried = u16::from_le_bytes([
                bytes[items.inventory.start + 2],
                bytes[items.inventory.start + 3],
            ]);
            let stats_end = sections.items_offset - sections.skill_ranks.len() - 2;
            (carried, sections.stats, stats_end)
        };
        let mut changed = false;
        for record in (0x38..0x88).step_by(4) {
            let index = u16::from_le_bytes([bytes[record + 2], bytes[record + 3]]);
            if index > carried {
                bytes[record + 2..record + 4].fill(0);
                changed = true;
            }
        }
        if clear_invalid_gold(&mut stats, &validation.stat_schema) {
            let encoded = encode_stats(&stats, widths)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if encoded.len() != stats_end - STATS_OFFSET {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "saved stat block changed size",
                ));
            }
            bytes[STATS_OFFSET..stats_end].copy_from_slice(&encoded);
            changed = true;
        }
        if changed {
            let sealed = d2_save::save_header::checksum(bytes);
            bytes[12..16].copy_from_slice(&sealed.to_le_bytes());
        }
        Ok(())
    }

    fn validate_load(
        &self,
        validation: &CharacterValidation,
        difficulty: u8,
        realm_ladder: Option<bool>,
        retain_items: bool,
    ) -> Result<ValidatedCharacter<'_>, CharacterLoadRefusal> {
        let save_bytes = &self.save.bytes;
        let saved_ladder = self.save.status & LADDER_STATUS != 0;
        if let Some(expected_ladder) = realm_ladder
            && expected_ladder != saved_ladder
        {
            return Err(CharacterLoadRefusal::new(
                if saved_ladder { 0x1a } else { 0x19 },
                "saved Ladder flag disagrees with the game mode",
            ));
        }
        if self.save.is_hardcore() && self.save.status & DEAD_STATUS != 0 {
            return Err(CharacterLoadRefusal::new(
                0x15,
                "Hardcore save is marked dead",
            ));
        }
        let progress_step = if self.save.is_expansion() { 5 } else { 4 };
        let required_progress = difficulty * progress_step;
        if self.save.progression < required_progress {
            return Err(CharacterLoadRefusal::new(
                0x10 + u32::from(difficulty),
                format!(
                    "saved title progression is below {required_progress} for difficulty {difficulty}"
                ),
            ));
        }
        if self.save.status & NEW_CHARACTER_STATUS != 0 {
            // A marked save with trailing data fails before the loader reads quests.
            return Err(CharacterLoadRefusal::new(
                9,
                "new-character save has trailing data",
            ));
        }
        // Check quest flags first. An invalid quest block returns 2.
        let quest_records =
            read_quests(save_bytes).map_err(|error| CharacterLoadRefusal::new(2, error))?;
        // Check waypoints before stats and skills. Invalid waypoints return 3.
        read_waypoints(save_bytes)
            .map_err(|error| CharacterLoadRefusal::new(3, error.to_string()))?;
        // Check NPC introductions before stats. An invalid block returns 0x0b.
        let npc_introductions = read_npc_introductions(save_bytes)
            .map_err(|error| CharacterLoadRefusal::new(0x0b, error.to_string()))?;
        let sections =
            CountedCharacterSections::parse(save_bytes, |id| validation.stat_schema.widths(id))
                .map_err(|error| {
                    let error_code = match &error {
                        CharacterSectionError::Stats(_) => 4,
                        CharacterSectionError::Skills(_) => 5,
                    };
                    CharacterLoadRefusal::new(error_code, error.to_string())
                })?;
        let items = if retain_items {
            read_validated_player_items(save_bytes, sections.items_offset, &validation.item_tables)
                .map(|items| (items.corpse.end, Some(items)))
        } else {
            validate_inventory_and_corpse(
                save_bytes,
                sections.items_offset,
                &validation.item_tables,
            )
            .map(|tail| (tail, None))
        };
        let items = items
            .and_then(|(tail, items)| {
                if self.save.is_expansion() {
                    let end = validate_expansion_tail(save_bytes, tail, &validation.item_tables)?;
                    // A stored golem requires a learned skill. Reject the save before the
                    // player is linked into the world, even if a later cast would be blocked.
                    let params = ItemListParams {
                        mercenary: self.save.saved_hireling().is_some(),
                        expansion: true,
                    };
                    if end > tail
                        && read_item_section_records(
                            save_bytes,
                            sections.items_offset,
                            &params,
                            &validation.item_tables,
                        )
                        .map_err(ItemSectionError::Golem)?
                        .golem
                        .is_some()
                        && !self.bootstrap.base_skill_levels(sections.skill_ranks).iter().any(|entry| {
                            i32::from(entry.skill) == crate::monster::live::combat::merc_load::SKILL_IRON_GOLEM
                                && entry.level > 0
                        })
                    {
                        return Err(ItemSectionError::Golem("missing Iron Golem skill".into()));
                    }
                }
                Ok(items)
            })
            .map_err(|error| {
                let error_code = match &error {
                    ItemSectionError::Inventory(_) => 7,
                    ItemSectionError::Corpse(_) => 8,
                    ItemSectionError::Mercenary(_) | ItemSectionError::Golem(_) => 0x0a,
                };
                CharacterLoadRefusal::new(error_code, error.to_string())
            })?;
        Ok(ValidatedCharacter {
            sections,
            items,
            quest_records,
            npc_introductions,
        })
    }

    fn load(
        &mut self,
        validation: &CharacterValidation,
        unit_id: NonZeroU32,
        peer: Option<Peer>,
        difficulty: u8,
        realm_ladder: Option<bool>,
        owner_room: Option<&mut PreparedOwnerRoom>,
        mut ordinary_act: Option<&mut ordinary_act::ActOneBootstrap>,
        paired_backpack: Option<PairedOwnerLoad<'_>>,
        quest_game: &mut QuestGame,
        carried: Option<&mut carried_items::CarriedItems>,
    ) -> io::Result<ApplicationLoad> {
        if self.player.is_some() {
            return Err(io::Error::other(
                "character slot already has a loaded player",
            ));
        }
        if self.save.status & NEW_CHARACTER_STATUS != 0 && self.save.bytes.len() == HEADER_LEN {
            self.create_new_character(validation, difficulty, ordinary_act.as_deref_mut())?;
        } else {
            if let Err(error) = self.normalize_loaded_save(validation) {
                eprintln!("character load refused: {error}");
                return Ok(ApplicationLoad::Refused(s2c::SystemError { error_code: 4 }));
            }
        }
        let retain_door_cursor = paired_backpack
            .as_ref()
            .is_some_and(|load| load.retain_door_cursor);
        let retain_items = retain_door_cursor
            || self.backpack_grid.is_some()
            || (owner_room.is_some() && peer.is_none())
            || paired_backpack
                .as_ref()
                .is_some_and(|backpack| backpack.reserved_item.is_some());
        let party_poll = peer.is_some()
            && owner_room.as_ref().is_some_and(|room| room.complete_neighborhood);
        let validated = match self.validate_load(
            validation,
            difficulty,
            realm_ladder,
            retain_items || party_poll,
        ) {
            Ok(load) => load,
            Err(error) => {
                eprintln!("character load refused: {}", error.detail);
                return Ok(ApplicationLoad::Refused(s2c::SystemError {
                    error_code: error.error_code,
                }));
            }
        };
        let town = validation
            .levels
            .starting_town(&self.save.bytes, difficulty)?;
        let staged_quest = quest_game.stage(&self.save, &validated, difficulty);
        let ValidatedCharacter {
            sections,
            items: mut saved_items,
            quest_records,
            npc_introductions,
        } = validated;
        let owner_placement = if let Some(room) = owner_room {
            let placement = room.resolve(&town)?;
            if room
                .ordinary_walk
                .as_ref()
                .is_some_and(|walk| !walk.can_enter(placement.position))
            {
                return Ok(ApplicationLoad::Refused(s2c::SystemError { error_code: 7 }));
            }
            Some((placement, room))
        } else {
            None
        };
        let ranked_skills = sections
            .skill_ranks
            .iter()
            .take(SKILL_COUNT)
            .filter(|&&rank| rank != 0)
            .count();
        println!(
            "loaded {} saved stat entries and {ranked_skills} ranked skills",
            sections.stats.len()
        );
        let mut player = self.unplaced_player(unit_id, peer, sections.skill_ranks, quest_records)?;
        // The accepted owner takes its seed from the hosted game's stream at the link.
        if let Some(act) = ordinary_act.as_deref_mut() {
            act.link_owner(unit_id);
        }
        if owner_placement.is_none()
            && let Some(grid) = self.backpack_grid
            && let Some(items) = saved_items.take()
        {
            player.saved_backpack =
                v96_storage::restore_backpack(items, &validation.item_tables, grid);
        }
        if party_poll {
            player.roster_level = validation.stat_schema.roster_level(&sections.stats);
            if let (Some(pair), Some(items)) = (&paired_backpack, &saved_items) {
                player.life_percent = pair.party_automap.admission_life(
                    self,
                    &player,
                    &validation.stat_schema,
                    &sections,
                    items,
                );
            }
            // A party snapshot alone does not enable inventory storage or movement.
            if !retain_items {
                saved_items = None;
            }
        }
        if let Some((_, room)) = &owner_placement
            && peer.is_none()
            && room.prepared.single_room_neighborhood
            && room.prepared.act.is_some()
            && room.encounter_spec.is_none()
            && let Some(items) = &saved_items
        {
            player.intrinsic_skills = self.plain_saved_intrinsic_skills(&player, &sections, items);
        }
        let mut inventory_packets = Vec::new();
        let mut inventory = None;
        let mut saved_vitals = None;
        let mut next_item_ids = None;
        if let Some((_, room)) = &owner_placement
            && peer.is_none()
            && room.complete_neighborhood
            && room.prepared.act.is_some()
            && let Some(saved_items) = &saved_items
        {
            let encounter = room.encounter_spec.filter(|spec| spec.target.is_none());
            if validation.neutral_vital_stats
                && room.prepared.single_room_neighborhood
                && (encounter.is_some()
                    || room.idle_status_delay.is_some()
                    || room.life_recurrence.is_some())
            {
                saved_vitals = self.plain_saved_vitals(
                    &player.base_skills,
                    &sections,
                    saved_items,
                    &validation.stat_schema,
                    encounter.map(|encounter| encounter.spec.initial_target_life_q8),
                );
            }
            // Reserve the only other item this scalar room can publish.
            let reserved_loot = match &room.target_loot {
                Some(TargetLoot::Awaiting { template, .. }) => Some(template.item_id()),
                _ => None,
            };
            let mut ids = room.saved_item_ids;
            let (owned, packets) = if room.prepared_equipped_root {
                let Some((owned, equip)) = OwnerInventory::prepare_equipped_root(
                    saved_items,
                    &validation.item_tables,
                    &mut ids,
                    unit_id.get(),
                ) else {
                    eprintln!(
                        "character load refused: --prepared-equipped-root requires one supported compact head record"
                    );
                    return Ok(ApplicationLoad::Refused(s2c::SystemError { error_code: 7 }));
                };
                (owned, vec![equip])
            } else {
                OwnerInventory::prepare(
                    saved_items,
                    &validation.item_tables,
                    &mut ids,
                    reserved_loot,
                )
            };
            inventory = Some(owned);
            inventory_packets = packets;
            next_item_ids = Some(ids);
        }
        let act_timer = paired_backpack.as_ref().and_then(|load| load.act_timer);
        if let Some(backpack) = paired_backpack
            && let Some(grid) = self.backpack_grid
            && let Some(saved) = &saved_items
            && let Some((owned, packets)) = OwnerInventory::prepare_backpack(
                saved,
                &validation.item_tables,
                grid,
                backpack.ids,
                backpack.sibling,
                backpack.reserved_item,
            )
        {
            inventory = Some(owned);
            inventory_packets = packets;
        }
        if retain_door_cursor && inventory.is_none() {
            inventory = saved_items
                .as_ref()
                .map(OwnerInventory::with_unprojected_roots);
        }
        // Queue the realm owner's live inventory at the usual load-time item update.
        if let Some(carried) = carried
            && owner_placement.is_none()
            && peer.is_none()
            && inventory_packets.is_empty()
        {
            inventory_packets = carried.restore(
                &self.save.bytes,
                &sections,
                &validation.item_tables,
                unit_id.get(),
                realm_ladder.unwrap_or(false),
            );
        }
        let has_inventory = !inventory_packets.is_empty();
        let owner_placement = owner_placement.map(|(placement, room)| {
            let mut owner = room.stage_owner(
                &player,
                placement,
                saved_items,
                inventory,
                saved_vitals,
                npc_introductions.secondary[usize::from(difficulty)],
            );
            if peer.is_none()
                && room.strength_allocation_enabled
                && room.supports_strength_allocation()
                && let Some(items) = &owner.saved_items
                && self.save.status & DEAD_STATUS == 0
                && self.has_plain_classic_profile(&player.base_skills, items)
            {
                owner.strength_allocation =
                    StrengthAllocation::from_save(&sections, &validation.stat_schema);
            }
            (owner, room)
        });
        let owner_alignment = owner_placement
            .as_ref()
            .and_then(|(owner, _)| owner.owner_alignment);
        let mut packets = self.bootstrap_packets(
            &player,
            owner_alignment,
            validation,
            inventory_packets,
            &staged_quest,
            difficulty,
        )?;
        let load_priming_at = packets.len();
        // Check additional packets before publishing an owner to a grouped bootstrap.
        if !staged_quest.publishes()
            && let Some((owner, room)) = &owner_placement
            && (player.intrinsic_skills.is_some_and(|skills| {
                skills.left.is_some() || skills.right.is_some_and(|skill| skill != ATTACK)
            }) || (room.waypoint.is_some() && !has_inventory))
        {
            let mut room_packets = Vec::new();
            room.append_bootstrap(owner.placement, unit_id, &town, act_timer, &mut room_packets);
            Self::check_grouped_bootstrap(packets.iter().chain(&room_packets))?;
        }
        let ordinary_act = ordinary_act.filter(|_| town.act == 0);
        if let Some(act) = ordinary_act.as_deref() {
            packets.extend(act.packets(town));
        }
        let pending_saved_experience = if peer.is_none()
            && owner_placement
                .as_ref()
                .is_some_and(|(_, room)| room.idle_experience.is_some())
            && validation
                .stat_schema
                .can_project_authored_gold_or_experience(EXPERIENCE_STAT)
        {
            let mut records = sections
                .stats
                .iter()
                .filter(|stat| stat.id == EXPERIENCE_STAT);
            if let Some(stat) = records.next()
                && stat.param == 0
                && stat.value <= i32::MAX as u32
                && records.next().is_none()
            {
                NonZeroU32::new(stat.value)
            } else {
                None
            }
        } else {
            None
        };
        if let Some((owner, room)) = &owner_placement {
            room.append_bootstrap(owner.placement, unit_id, &town, act_timer, &mut packets);
        }
        if staged_quest.publishes() {
            QueuedMessageBudget::default().try_append(&packets)?;
        }
        *quest_game = staged_quest;
        self.player = Some(UnplacedPlayer {
            load_priming_at: Some(load_priming_at),
            ..player
        });
        if let Some((owner, room)) = owner_placement {
            room.commit(owner, &town);
            if let Some(ids) = next_item_ids {
                room.saved_item_ids = ids;
            }
            if let Some(total) = pending_saved_experience {
                room.occupant
                    .as_mut()
                    .expect("committed room has an owner")
                    .pending_saved_experience = Some(total);
            }
        }
        let waypoint = town
            .waypoint
            .map_or_else(|| "none".to_owned(), |index| index.to_string());
        let difficulty_name = ["Normal", "Nightmare", "Hell"][usize::from(difficulty)];
        println!(
            "selected {difficulty_name} starting town {} in act {} (waypoint {waypoint})",
            town.level_id,
            town.act + 1,
        );
        // Saved inventory, quest snapshots and the ordinary act pair may span groups.
        let load = if (staged_quest.publishes() || has_inventory || ordinary_act.is_some())
            && packets
                .iter()
                .map(|message| message.encode().len())
                .sum::<usize>()
                > ApplicationLoad::GROUPED_MAX_BYTES
        {
            ApplicationLoad::ReadyQueued(packets)
        } else {
            ApplicationLoad::ReadyGrouped(packets)
        };
        Ok(load)
    }

    fn plain_saved_intrinsic_skills(
        &self,
        player: &UnplacedPlayer,
        sections: &CountedCharacterSections<'_>,
        items: &SavedPlayerItems,
    ) -> Option<IntrinsicSkills> {
        let [left, right, ..] = self.save.selected_skills;
        if !self.has_plain_classic_profile(&player.base_skills, items)
            || !sections.stats.is_empty()
            || left.item_index != 0
            || right.item_index != 0
        {
            return None;
        }
        // No retained item, saved stat, or held passive contributes a skill
        // bonus, and this prepared authored room has no effect producers.
        let left = match left.skill_word {
            u16::MAX => None,
            skill if player.has_selectable_intrinsic_skill(skill) => Some(skill),
            _ => return None,
        };
        let right = match right.skill_word {
            u16::MAX => None,
            ATTACK => Some(ATTACK),
            skill if player.has_selectable_intrinsic_skill(skill) => Some(skill),
            _ => return None,
        };
        Some(IntrinsicSkills { left, right })
    }

    fn has_plain_classic_profile(
        &self,
        base_skills: &[s2c::SkillLevel],
        items: &SavedPlayerItems,
    ) -> bool {
        let bytes = &self.save.bytes;
        // The v96 header has already been checked. The mercenary loader checks
        // seed, name and experience even when the game is Classic.
        let has_mercenary = header_merc_present(bytes);
        !self.save.is_expansion()
            && bytes[0x10] & 1 == 0
            && !has_mercenary
            && items.records.is_empty()
            && items.corpse.end == bytes.len()
            && bytes.get(items.corpse.clone()) == Some(b"JM\0\0".as_slice())
            && self.bootstrap.held_skills_are_plain(base_skills)
    }

    fn plain_saved_vitals(
        &self,
        base_skills: &[s2c::SkillLevel],
        sections: &CountedCharacterSections<'_>,
        items: &SavedPlayerItems,
        stat_schema: &SavedStatSchema,
        encounter_life_q8: Option<NonZeroU16>,
    ) -> Option<PlainSavedVitals> {
        if self.save.status & DEAD_STATUS != 0
            || sections.stats.len() != stat_cost_bin::VITAL_STAT_COUNT
            || !self.has_plain_classic_profile(base_skills, items)
        {
            return None;
        }
        let saved = stat_schema.saved_vitals(&sections.stats)?;
        let life = saved.life.current_q8?;
        let max_life = saved.life.base_max_q8?;
        let mana = saved.mana.current_q8?;
        let max_mana = saved.mana.base_max_q8?;
        saved.stamina.current_q8?;
        let max_stamina = saved.stamina.base_max_q8?;
        // Each stat loads independently. The writer emits current values before maxima.
        if life.value > max_life.value
            || encounter_life_q8.is_some_and(|life| u32::from(life.get()) > max_life.value)
            || max_mana.value == 0
            || mana.value > max_mana.value
        {
            return None;
        }
        // This profile has no modifiers. The status projection uses saved mana
        // and effective maximum stamina when both have exact wire balances.
        Some(PlainSavedVitals {
            status: OwnerVitals::from_confirmed_q8(mana.value, max_stamina.value),
            life_q8: life.value,
            max_life_q8: max_life.value,
            restored_stamina_q8: max_stamina.value,
        })
    }

    fn unplaced_player(
        &self,
        unit_id: NonZeroU32,
        peer: Option<Peer>,
        ranks: &[u8],
        quest_records: v96_storage::QuestRecords,
    ) -> io::Result<UnplacedPlayer> {
        Ok(UnplacedPlayer {
            unit_id,
            peer,
            base_skills: self.bootstrap.base_skill_levels(ranks),
            bindings: Hotkeys::read(&self.save.bytes)?,
            intrinsic_skills: None,
            roster_level: None,
            life_percent: None,
            saved_backpack: None,
            quest_records: v96_storage::restore_quest_records(quest_records),
            load_priming_at: None,
        })
    }

    fn bootstrap_packets(
        &self,
        player: &UnplacedPlayer,
        owner_alignment: Option<OwnerAlignment>,
        validation: &CharacterValidation,
        inventory: Vec<ServerMessage>,
        quest_game: &QuestGame,
        difficulty: u8,
    ) -> io::Result<Vec<ServerMessage>> {
        let assignment = player.assignment(&self.save);
        let mut packets = match owner_alignment {
            Some(alignment) => {
                self.bootstrap
                    .packets_with_alignment(assignment, &player.base_skills, alignment)?
            }
            None => self.bootstrap.packets(assignment, &player.base_skills)?,
        };
        let IntrinsicSkills { left, right } = player.intrinsic_skills.unwrap_or_default();
        // Saved non-Attack pointers are restored before owner control.
        for (is_left, selected) in [(true, left), (false, right)] {
            if let Some(skill) = selected
                && skill != ATTACK
            {
                packets.push(player.intrinsic_skill_packet(is_left, skill));
            }
        }
        // The owner starts on set I. The saved equipment is already in its active slots.
        if save_file::weapon_swapped(&self.save.bytes) {
            packets.push(ServerMessage::WeaponSwitch(s2c::WeaponSwitch {}));
        }
        quest_game.append_messages(&player.quest_records[usize::from(difficulty)], &mut packets);
        // Queue owner control and portal flags before owner-only items and hotkeys.
        packets.extend([
            ServerMessage::GameHandshake(s2c::GameHandshake {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id: player.unit_id.get(),
            }),
            ServerMessage::PortalFlags(s2c::PortalFlags {
                flags: validation.levels.initial_owner_portal_flags(),
            }),
        ]);
        packets.extend(inventory);
        packets.extend(
            player
                .bindings
                .bootstrap_messages(self.bootstrap.skill_count()),
        );
        // Player-data replay is separate from the earlier saved fixup.
        if let Some(skill) = left {
            packets.push(player.intrinsic_skill_packet(true, skill));
        }
        if let Some(skill) = right
            && (skill != ATTACK || left.is_some())
        {
            packets.push(player.intrinsic_skill_packet(false, skill));
        }
        Ok(packets)
    }

    fn check_prepared_bootstrap(
        &self,
        validation: &CharacterValidation,
        room: &PreparedOwnerRoom,
        town: &StartingTown,
        placement: RoomPlacement,
        difficulty: u8,
        realm_ladder: Option<bool>,
        quest_game: QuestGame,
    ) -> io::Result<()> {
        // A character refused by the normal loader won't produce a bootstrap group.
        let Ok(validated) = self.validate_load(validation, difficulty, realm_ladder, false) else {
            return Ok(());
        };
        let unit_id = NonZeroU32::new(u32::from(PRIMARY_CHARACTER.0)).unwrap();
        let staged_quest = quest_game.stage(&self.save, &validated, difficulty);
        if matches!(staged_quest, QuestGame::OutsideDomain) {
            // Enabling this projection adds no preflight constraint to an ordinary save.
            return Ok(());
        }
        let player = self.unplaced_player(
            unit_id,
            None,
            validated.sections.skill_ranks,
            validated.quest_records,
        )?;
        // Check the owner-only inventory and skill messages on successful load.
        let mut packets = self.bootstrap_packets(
            &player,
            room.initial_owner_alignment(),
            validation,
            Vec::new(),
            &staged_quest,
            difficulty,
        )?;
        room.append_bootstrap(placement, unit_id, town, None, &mut packets);
        if staged_quest.publishes() {
            QueuedMessageBudget::default().try_append(&packets)
        } else {
            Self::check_grouped_bootstrap(&packets)
        }
    }

    fn check_grouped_bootstrap<'a>(
        packets: impl IntoIterator<Item = &'a ServerMessage>,
    ) -> io::Result<()> {
        let bytes = packets
            .into_iter()
            .map(|message| message.encode().len())
            .sum::<usize>();
        let limit = ApplicationLoad::GROUPED_MAX_BYTES;
        if bytes > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "initial prepared room bootstrap is {bytes} decoded bytes and exceeds one {limit}-byte group"
                ),
            ));
        }
        Ok(())
    }

    fn apply_command(&mut self, peer: Option<Peer>, command: &ClientMessage) {
        let (ClientMessage::BindHotkey(command), Some(player)) = (command, &mut self.player) else {
            return;
        };
        if player.peer != peer {
            return;
        }
        let base_skills = &player.base_skills;
        player
            .bindings
            .bind(command, self.bootstrap.skill_count(), |skill| {
                base_skills.iter().any(|entry| entry.skill == skill)
            });
    }

    fn release(&mut self, peer: Peer, room: Option<&mut PreparedOwnerRoom>) {
        let Some(player) = self
            .player
            .as_ref()
            .filter(|player| player.peer == Some(peer))
        else {
            return;
        };
        if let Some(room) = room {
            if !room
                .occupant
                .as_ref()
                .is_some_and(|owner| owner.belongs_to(player))
            {
                return;
            }
            room.release();
        }
        self.player = None;
    }
}

fn character_game_flags(expansion: bool, difficulty: u8, ladder: bool) -> s2c::GameFlags {
    s2c::GameFlags {
        difficulty,
        arena_flags: 0x0000_0004
            | (u32::from(difficulty) << 12)
            | (u32::from(expansion) << 20)
            | (u32::from(ladder) << 21),
        expansion: u8::from(expansion),
        ladder: u8::from(ladder),
    }
}

impl Application for CharacterAdmission {
    fn game_flags(&self) -> s2c::GameFlags {
        character_game_flags(
            self.slot.save.is_expansion(),
            self.difficulty,
            self.realm_ladder.unwrap_or(false),
        )
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        let unit_id = NonZeroU32::new(u32::from(PRIMARY_CHARACTER.0)).unwrap();
        let load = self.load_for_peer(unit_id)?;
        self.hosted_output.clear();
        self.hosted_world = match &load {
            ApplicationLoad::Ready(packets)
            | ApplicationLoad::ReadyGrouped(packets)
            | ApplicationLoad::ReadyQueued(packets) => {
                hosted_world::HostedWorld::from_bootstrap(packets, &self.prepared_objects)
            }
            ApplicationLoad::Refused(_) => None,
        };
        Ok(load)
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.ready_saved_items().is_some()
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let hosted = std::mem::take(&mut self.hosted_output);
        if !self.owner_ready_for_load_complete() {
            return Ok(hosted);
        }
        let mut packets = self.advance_ready_scalar_owner(frame, commands)?;
        if !hosted.is_empty() {
            packets.splice(0..0, hosted);
        }
        Ok(packets)
    }

    fn queue_active_pongs(&self) -> bool {
        true
    }

    fn egress_load_priming_at(&self) -> Option<usize> {
        self.egress_frames?;
        self.slot.player.as_ref()?.load_priming_at
    }

    fn egress_client(&mut self) -> Option<crate::egress::frame::Client> {
        let mana_regen = self.egress_frames?;
        let player = self.slot.player.as_ref()?;
        let stats = self
            .validation
            .stat_schema
            .inspect(&self.slot.save.bytes)
            .inspect_err(|error| eprintln!("egress frames: saved stats unavailable: {error}"))
            .ok()?;
        // Only prepared rooms put the owner on an update list. Keep unplaced owners on the
        // scripted path to avoid repeating the bit-21 refresh every frame.
        let owner = self
            .owner_room
            .as_ref()
            .and_then(|room| room.occupant.as_ref())?;
        // One player: its own room is the only update list the client reads.
        const OWNER_ROOM: u32 = 0;
        let mut client = egress_client::owner_client(
            egress_client::OwnerIdentity {
                guid: player.unit_id.get(),
                class: self.slot.save.class_id,
                name: &self.slot.save.name,
                level: admitted_stat(&stats, save_file::STAT_LEVEL) as u8,
            },
            &stats,
            Some(owner.placement.position),
            Some((OWNER_ROOM, vec![OWNER_ROOM])),
            mana_regen,
        );
        // Prepared rooms are Act I presets (`LevelTable::prepared_act_one_preset`).
        client.level_act = Some(0);
        let words = player.quest_records[usize::from(self.difficulty)];
        client.quest_record = self.quest_timer_record(words).to_vec();
        Some(client)
    }

    fn egress_quests(&mut self) -> Option<crate::egress::quests::QuestFixture> {
        self.egress_frames?;
        self.quest_timer_fixture()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        true
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.advance_frame(frame, commands, false)
    }

    fn advance_frame(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
        owner_ready: bool,
    ) -> io::Result<Vec<ServerMessage>> {
        self.advance_hosted_frame(frame, commands, owner_ready)
    }

    fn open_host(&self) -> bool {
        self.open_host
    }

    fn load_network_save(&mut self, save: &[u8]) -> io::Result<Result<(), u32>> {
        // Load refusal codes for save headers and modern save data.
        let spec = crate::save_transfer::UploadGameSpec {
            char_name: std::str::from_utf8(&self.slot.save.name).unwrap_or(""),
            expansion: self.slot.save.is_expansion(),
            hardcore: self.slot.save.is_hardcore(),
            difficulty: self.difficulty,
            ladder: self.realm_ladder.unwrap_or(false),
            is_bnet: self.realm_ladder.is_some(),
        };
        let mut uploaded = match self.validation.parse_upload(save, &spec) {
            Ok(uploaded) => uploaded,
            Err(code) => return Ok(Err(code)),
        };
        self.validation.resolve_hireling(&mut uploaded);
        self.slot.save = uploaded;
        // The host can reuse this slot. Only creating a player from this upload
        // should preserve the NEW flag on starter items.
        self.slot.created = false;
        Ok(Ok(()))
    }

    fn save_to_buffer(&mut self) -> io::Result<Option<Vec<u8>>> {
        if !self.open_host || self.slot.player.is_none() {
            return Ok(None);
        }
        self.write_character_save(false)?;
        Ok(self
            .snapshot
            .as_mut()
            .and_then(CharacterSnapshot::take_written))
    }

    fn save_periodic(&mut self) -> io::Result<()> {
        // An open host writes no file: the session's checkpoint takes `save_to_buffer` into
        // the client save, which the frame flush trickles out in 0xB3 parts.
        if self.open_host {
            return Ok(());
        }
        // Only the in-place local writer has a periodic trigger. Snapshot outputs
        // publish once at the terminal step.
        if !self
            .snapshot
            .as_ref()
            .is_some_and(CharacterSnapshot::is_in_place)
            || self.slot.player.is_none()
        {
            return Ok(());
        }
        self.write_character_save(false)
    }

    fn save(&mut self) -> io::Result<()> {
        self.write_character_save(true)
    }
}

impl CharacterAdmission {
    fn advance_ready_scalar_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let room = self.owner_room.as_mut().expect("ready owner has a room");
        let owner = room.occupant.as_mut().expect("ready room has an owner");
        let previous_placement = owner.placement;
        // Observe the previous room before movement or pickup.
        let unit_id = owner.unit_id.get();
        let old_adjacent = active_rooms(&room.prepared.topology, previous_placement.room);
        let sweep_removals = owner
            .encounter
            .as_mut()
            .and_then(|encounter| encounter.loot.as_mut())
            .map(|loot| {
                loot.ground
                    .observe(frame, unit_id, previous_placement.room, &old_adjacent)
            })
            .unwrap_or_default();
        let mut packets = Vec::new();
        let _ = if owner.town_stamina_q8.is_some() {
            let inputs = owner.town_movement_inputs(frame as u32, commands, &mut packets);
            room.advance_movement(inputs, None, None, None)
        } else {
            room.advance_movement(
                coordinate_walks(commands).map(OwnerMovementInput::Walk),
                None,
                None,
                None,
            )
        };
        let owner = room.occupant.as_mut().expect("ready room has an owner");
        let crossed_level = owner.placement.room.area != previous_placement.room.area;
        if crossed_level {
            if let Some(encounter) = &mut owner.encounter
                && encounter.room == previous_placement.room
            {
                packets.extend(encounter.finish_on_room_exit(frame)?);
            }
            let link = room
                .level_link
                .as_ref()
                .expect("level crossing uses a prepared link");
            packets.extend(link.entry_packet(owner.placement.room, owner.saved_intro2));
        }
        packets.extend(room.take_room_delta().into_packets());
        packets.splice(0..0, sweep_removals);
        if crossed_level {
            // Reserve the ordered transition prefix together before emitting optional replies.
            QueuedMessageBudget::default().try_append(&packets)?;
        }
        let player = self
            .slot
            .player
            .as_mut()
            .expect("ready room has a loaded player");
        player.select_intrinsic_skills(commands, &mut packets);
        let owner = room.occupant.as_mut().expect("ready room has an owner");
        let snapshot_accepts_changes = self
            .snapshot
            .as_ref()
            .is_some_and(CharacterSnapshot::accepts_changes);
        if snapshot_accepts_changes {
            owner.advance_inventory(
                frame,
                commands,
                &self.slot.save.bytes,
                &player.bindings.image(),
                &self.validation,
                &mut packets,
            );
        }
        let settled_vitals = owner.vitals.filter(|_| {
            self.snapshot.is_none()
                && owner.placement.position == previous_placement.position
                && owner.walk_destination.is_none()
        });
        if let Some(encounter) = &mut owner.encounter {
            let strike = encounter
                .target
                .is_some_and(|target| commands.iter().any(|message| target.matches_cast(message)));
            encounter.advance_with_vitals(
                frame,
                owner.placement,
                strike,
                settled_vitals,
                &mut packets,
            )?;
            if matches!(encounter.state, OwnerEncounterState::Defeated)
                && let Some(reward) = &mut self.target_reward
            {
                reward.earn(&mut packets);
            }
            if let Some(removal) = encounter
                .loot_in_room(owner.placement.room)
                .and_then(|loot| loot.state.finish_frame(frame))
            {
                // Pickups run before the sweep. A prior sweep's removal precedes this frame's updates.
                packets.insert(0, removal);
            }
        }
        if let Some(recurrence) = &mut owner.life_recurrence
            && let Some(previous_q8) = recurrence.advance(frame)
        {
            let current_q8 = recurrence.current_q8;
            let status = settled_vitals.and_then(|vitals| {
                vitals.after_life_change(previous_q8, current_q8, owner.placement.position)
            });
            packets.push(
                status.unwrap_or_else(|| authored_reward_attribute(OWNER_LIFE_STAT, current_q8)),
            );
        }
        if let Some(vitals) = owner.vitals
            && let Some(status) = &mut owner.idle_status
            && status.is_due(frame, owner.walk_destination.is_none())
        {
            owner.idle_status = None;
            packets.push(vitals.walk_verify(owner.placement.position));
        }
        let mut queue_message = |message| {
            if QueuedMessageBudget::default()
                .try_append(packets.iter().chain(std::iter::once(&message)))
                .is_err()
            {
                return false;
            }
            packets.push(message);
            true
        };
        owner
            .overhead
            .advance(frame as u32, owner.unit_id, commands, &mut queue_message);
        if let Some(waypoint) = &mut owner.waypoint {
            let cursor_empty = owner
                .inventory
                .as_ref()
                .is_some_and(|inventory| !inventory.has_cursor());
            waypoint.advance(
                commands,
                owner.placement,
                cursor_empty,
                |point| room.prepared.is_clear_subtile(point, None),
                &mut queue_message,
            );
        }
        if snapshot_accepts_changes && let Some(experience) = &mut owner.idle_experience {
            experience.advance(&mut queue_message);
        }
        if let Some(total) = owner.pending_saved_experience
            && queue_message(ServerMessage::AddExpDword(s2c::AddExpDword {
                amount: total.get(),
            }))
        {
            owner.pending_saved_experience = None;
        }
        // Current observation and inputs have settled. The sweep changes
        // custody now and leaves any removal for the next observation.
        if let Some(encounter) = &mut owner.encounter
            && let Some(loot) = &mut encounter.loot
        {
            let item_room = encounter.room;
            let linked = loot.ground.holds(item_room, loot.state.item_id());
            let active = active_rooms(&room.prepared.topology, owner.placement.room);
            loot.ground.sweep(frame, active);
            if linked && !loot.ground.holds(item_room, loot.state.item_id()) {
                loot.state.retire_swept();
            }
        }
        if snapshot_accepts_changes && let Some(allocation) = &mut owner.strength_allocation {
            allocation.advance(commands, &mut packets);
        }
        Ok(packets)
    }

    /// Apply this frame's commands, then run the hosted world. Its output waits for the
    /// owner's next queued frame output.
    fn advance_hosted_frame(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
        owner_ready: bool,
    ) -> io::Result<Vec<ServerMessage>> {
        for command in commands {
            self.apply_command(command);
        }
        let owner = self
            .owner_room
            .as_ref()
            .and_then(|room| room.occupant.as_ref())
            .map(|owner| {
                let [x, y] = owner.placement.position;
                (owner.unit_id.get(), [i32::from(x), i32::from(y)])
            });
        if let Some(world) = &mut self.hosted_world {
            let output = world.advance(frame, owner_ready, owner);
            self.hosted_output.extend(output);
        }
        Ok(Vec::new())
    }

    /// Compose and write the character save. A terminal save releases the player.
    fn write_character_save(&mut self, terminal: bool) -> io::Result<()> {
        // Read the outcome while the departing owner still owns this placement.
        let native_writer = self.native_save_writer();
        let reward = self.earned_target_reward();
        let allocation = self
            .ready_owner()
            .and_then(|owner| owner.strength_allocation)
            .filter(StrengthAllocation::changed);
        let idle_experience = self
            .ready_owner()
            .and_then(|owner| owner.idle_experience.as_ref())
            .and_then(IdleOwnerExperience::earned_total);
        let life_q8 = self.owner_room.as_ref().and_then(|room| {
            if !room.owner_life_from_save {
                return None;
            }
            let initial = room.encounter_spec?.spec.initial_target_life_q8;
            let encounter = self.ready_owner()?.encounter.as_ref()?;
            let current = NonZeroU16::new(encounter.target_life_q8)?;
            (current != initial).then_some(current)
        });
        let waypoint_mask = self
            .ready_owner()
            .and_then(|owner| owner.waypoint.as_ref())
            .and_then(OwnerWaypoint::changed_mask);
        let inventory_changes = self
            .ready_owner()
            .and_then(|owner| owner.inventory.as_ref())
            .map(|inventory| inventory.save_plan(None, None))
            .filter(|plan| plan.append.is_some() || !plan.changes.is_empty());
        let in_place = self
            .snapshot
            .as_ref()
            .is_some_and(CharacterSnapshot::is_in_place);
        let taken;
        let player = if terminal {
            taken = self.take_player();
            taken.as_ref()
        } else {
            self.slot.player.as_ref()
        };
        let mut selections = player
            .and_then(|player| player.intrinsic_skills)
            .unwrap_or_default();
        let [saved_left, saved_right, ..] = self.slot.save.selected_skills;
        selections.left = selections
            .left
            .filter(|&skill| skill != saved_left.skill_word);
        selections.right = selections
            .right
            .filter(|&skill| skill != saved_right.skill_word);
        let prepared_stats_without_edits = idle_experience.is_none()
            && allocation.is_none()
            && selections.left.is_none()
            && selections.right.is_none()
            && self.owner_room.as_ref().is_some_and(|room| {
                room.idle_experience.is_some()
                    || (room.strength_allocation_enabled && room.supports_strength_allocation())
            });
        let target_loot = self
            .owner_room
            .as_mut()
            .and_then(|room| room.target_loot.as_mut());
        if !in_place
            && (prepared_stats_without_edits
                || (reward.is_none() && (self.target_reward.is_some() || target_loot.is_some())))
            && inventory_changes.is_none()
            && waypoint_mask.is_none()
        {
            let Some(player) = player else {
                return Ok(());
            };
            let original = hotkeys::read_image(&self.slot.save.bytes)?;
            if player.bindings.image() == *original {
                return Ok(());
            }
        }
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.set_native_writer(native_writer);
            let player = player
                .ok_or_else(|| io::Error::other("character snapshot requires a loaded session"))?;
            let schema = &self.validation.stat_schema;
            let draft_base = prepared_snapshot_base(
                &self.slot.save.bytes,
                self.difficulty,
                waypoint_mask,
                life_q8,
                idle_experience,
                allocation,
                schema,
            )?;
            let baseline = draft_base.as_ref();
            let bindings = &player.bindings;
            let tables = &self.validation.item_tables;
            match (inventory_changes, reward) {
                (Some(plan), reward) => {
                    let moves = plan
                        .changes
                        .iter()
                        .map(|change| change.saved_edit(baseline))
                        .collect::<Vec<_>>();
                    snapshot.write_with_inventory(
                        baseline,
                        bindings,
                        schema,
                        tables,
                        InventorySnapshotEdits {
                            moves: &moves,
                            append: plan.append,
                            stat: reward.map(|reward| (reward.stat_id, reward.packed_value)),
                        },
                        LOCAL_SAVE_LIMIT,
                    )?;
                }
                (None, Some(reward)) => snapshot.write_with_stat(
                    baseline,
                    bindings,
                    schema,
                    reward.stat_id,
                    reward.packed_value,
                )?,
                (None, None) => {
                    if selections.left.is_some() || selections.right.is_some() {
                        snapshot.write_with_intrinsic_selections(baseline, bindings, selections)?;
                    } else {
                        snapshot.write(baseline, bindings)?;
                    }
                }
            }
            if terminal && let Some(written) = snapshot.take_written() {
                // The next admission on this host uses the newly written save.
                let (_, save) = CharacterSave::parse(written, 0, 0)?;
                self.slot.save = save;
            }
            if !terminal {
                return Ok(());
            }
            if self.target_reward.is_some() {
                self.target_reward = Some(TargetReward::Published);
            }
            if let Some(loot) = target_loot {
                *loot = TargetLoot::Settled;
            }
        }
        Ok(())
    }
}

impl PairedCharacterAdmission {
    /// The departure of a seat's connection: its timers, party, trade and roster row retire;
    /// `announce_drop` lets a connection that ended without a leave request announce it.
    fn retire_departed(&mut self, peer: Peer, cause: DepartureCause, announce_drop: bool) {
        if let (Ok(seat), Some(timer)) = (character_slot_index(peer.identity), &mut self.act_timer)
        {
            timer.retire(seat, peer);
        }
        if let Ok(seat) = character_slot_index(peer.identity) {
            self.party_automap.retire(seat);
            // Remove the player from the party before aborting trade.
            let traders = Self::traders(&self.slots, self.owner_rooms.as_ref(), &self.validation);
            self.trade.depart(seat, &traders);
        }
        let survivor = self.party.unlink(peer);
        match (cause, character_slot_index(peer.identity)) {
            (DepartureCause::Watchdog, Ok(seat)) => {
                self.roster.unlink_disconnected(
                    peer,
                    survivor,
                    &self.slots[seat].save.name,
                    crate::multi_peer::DISCONNECT_TIMED_OUT,
                );
            }
            // Include the account in the event for this disconnect reason.
            (DepartureCause::Disconnected(event_type), Ok(seat)) => {
                self.roster.unlink_disconnected(
                    peer,
                    survivor,
                    &self.slots[seat].save.name,
                    event_type,
                );
            }
            // Announce a graceful leave with event 3 after cleanup, even if the final write
            // failed.
            (DepartureCause::Graceful | DepartureCause::LeaveIncomplete, Ok(seat)) => {
                self.roster.unlink_with_party_reset(
                    peer,
                    survivor,
                    Some(&self.slots[seat].save.name),
                );
            }
            // Announce a dropped connection with event 0 and no account before cleanup.
            (DepartureCause::Other, Ok(seat)) if announce_drop => {
                self.roster
                    .unlink_dropped(peer, survivor, &self.slots[seat].save.name);
            }
            _ => self.roster.unlink_with_party_reset(peer, survivor, None),
        }
        if let Some(PairedEncounter::Resident(resident)) = &mut self.shared_encounter {
            resident.resident.retire_viewer(peer);
        }
        if let Some(PairedEncounter::TimedDoor(door)) = &mut self.shared_encounter {
            door.retire(peer);
        }
        if let Some(PairedEncounter::RestoredShrine(shrine)) = &mut self.shared_encounter {
            shrine.retire(peer);
        }
        if let Some(item) = &mut self.ground_item
            && let Err(error) = item.retire(peer, cause, &self.slots, &self.validation)
        {
            eprintln!(
                "paired pickup snapshot failed for seat {}: {error}",
                peer.identity.0
            );
        }
    }
}

impl MultiPeerApplication for PairedCharacterAdmission {
    fn game_flags(&self, _peer: Peer) -> s2c::GameFlags {
        character_game_flags(self.slots[0].save.is_expansion(), NORMAL_DIFFICULTY, false)
    }

    fn game_frame(&mut self, game_frame: u32) {
        self.game_frame = game_frame;
    }

    fn egress_client(
        &mut self,
        peer: Peer,
    ) -> Option<(crate::egress::frame::Client, Option<usize>)> {
        let regen = self.egress_frames?;
        let index = character_slot_index(peer.identity).ok()?;
        let slot = &self.slots[index];
        let player = slot.player.as_ref().filter(|player| player.peer == Some(peer))?;
        let stats = self
            .validation
            .stat_schema
            .inspect(&slot.save.bytes)
            .inspect_err(|error| eprintln!("egress frames: saved stats unavailable: {error}"))
            .ok()?;
        let room = &self.owner_rooms.as_ref()?[index];
        let owner = room.occupant.as_ref()?;
        let center = owner.placement.room;
        let mut adjacent = vec![egress_room_id(center)];
        adjacent.extend(
            active_rooms(&room.prepared.topology, center)
                .into_iter()
                .filter(|&room| room != center)
                .map(egress_room_id),
        );
        Some((
            egress_client::owner_client(
                egress_client::OwnerIdentity {
                    guid: player.unit_id.get(),
                    class: slot.save.class_id,
                    name: &slot.save.name,
                    level: admitted_stat(&stats, save_file::STAT_LEVEL) as u8,
                },
                &stats,
                Some(owner.placement.position),
                Some((egress_room_id(center), adjacent)),
                regen[index],
            ),
            player.load_priming_at,
        ))
    }

    /// After the entrant's 0x04, queue mutual 0x5B roster rows and neutral 0x8D/0x8B/0x8C
    /// relations. Drain them in the same pass for the entrant and owners already transitioned so
    /// the next observation cannot duplicate them.
    fn egress_entered_membership(
        &mut self,
        entrant: ConnectionId,
    ) -> Vec<(ConnectionId, ServerMessage)> {
        if self.egress_frames.is_none() {
            return Vec::new();
        }
        let Some(rooms) = &self.owner_rooms else {
            return Vec::new();
        };
        let levels = self
            .slots
            .each_ref()
            .map(|slot| slot.player.as_ref().and_then(|player| player.roster_level));
        let mut snapshots = [None; 2];
        for (seat, slot) in self.slots.iter().enumerate() {
            let Some(peer) = slot.player.as_ref().and_then(|player| player.peer) else {
                continue;
            };
            if (peer.connection != entrant && !self.roster.entered(peer))
                || self.ready_seat(peer) != Some(seat)
            {
                continue;
            }
            let Some(owner) = rooms[seat].occupant.as_ref() else {
                continue;
            };
            let [x, y] = owner.placement.position;
            snapshots[seat] = Some(PeerSnapshot {
                peer,
                unit_id: owner.unit_id,
                name: &slot.save.name,
                class_id: slot.save.class_id,
                roster_level: levels[seat],
                position: Position { x, y },
            });
        }
        if !snapshots
            .iter()
            .flatten()
            .any(|snapshot| snapshot.peer.connection == entrant)
        {
            return Vec::new();
        }
        self.roster
            .reconcile(snapshots, levels, [usize::MAX; 2])
            .into_iter()
            .map(|reply| (reply.to, reply.message))
            .collect()
    }

    fn egress_gold(&self, peer: Peer) -> Option<u32> {
        let index = character_slot_index(peer.identity).ok()?;
        self.slots[index]
            .player
            .as_ref()
            .filter(|player| player.peer == Some(peer))?;
        self.trade.gold(index)
    }

    fn egress_position(&self, peer: Peer) -> Option<((u32, u32), (u32, u32))> {
        let index = character_slot_index(peer.identity).ok()?;
        self.slots[index]
            .player
            .as_ref()
            .filter(|player| player.peer == Some(peer))?;
        let owner = self.owner_rooms.as_ref()?[index].occupant.as_ref()?;
        let [x, y] = owner.placement.position;
        let [target_x, target_y] = owner.path_sp1;
        Some((
            (u32::from(x), u32::from(y)),
            (u32::from(target_x), u32::from(target_y)),
        ))
    }

    /// A save is due when the low 13 game-frame bits are zero, every 8192 frames from game
    /// creation. The first update follows the first increment. Exclude frame zero because this
    /// host can check before play starts.
    fn checkpoint_due(&self, _frame: u32) -> bool {
        self.game_frame != 0 && self.game_frame & 0x1fff == 0
    }

    /// Save every remaining player without removing them.
    fn save_periodic(&mut self, _frame: u32, peers: &[Peer]) -> io::Result<()> {
        for &peer in peers {
            let index = character_slot_index(peer.identity)?;
            self.write_persisted_save(index, peer, false)?;
        }
        Ok(())
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        let index = character_slot_index(peer.identity)?;
        let slot = &mut self.slots[index];
        let unit_id = NonZeroU32::new(u32::from(peer.identity.0)).unwrap();
        let snapshot = self.act_timer.as_ref().map(|timer| timer.current().clone());
        let mut ids = self.saved_item_ids;
        // The configured ID stays reserved for this game, even after pickup or expiry.
        let reserved_item = self
            .ground_item
            .as_ref()
            .map(paired_ground_item::PairedGroundItem::item_id);
        let (room, paired_backpack) = if let Some(rooms) = &mut self.owner_rooms {
            let [first, second] = rooms.each_mut();
            let (room, other) = if index == 0 {
                (first, second)
            } else {
                (second, first)
            };
            let other_inventory = other
                .occupant
                .as_ref()
                .and_then(|owner| owner.inventory.as_ref());
            (
                Some(room),
                Some(PairedOwnerLoad {
                    party_automap: &self.party_automap,
                    retain_door_cursor: matches!(
                        self.shared_encounter,
                        Some(PairedEncounter::TimedDoor(_))
                    ),
                    act_timer: snapshot.as_ref(),
                    ids: &mut ids,
                    sibling: other_inventory,
                    reserved_item,
                }),
            )
        } else {
            (None, None)
        };
        let load = slot.load(
            &self.validation,
            unit_id,
            Some(peer),
            NORMAL_DIFFICULTY,
            None,
            room,
            None,
            paired_backpack,
            &mut self.quest_game,
            None,
        )?;
        let mut load = load;
        if self.egress_frames.is_some()
            && let ApplicationLoad::Ready(packets)
            | ApplicationLoad::ReadyGrouped(packets)
            | ApplicationLoad::ReadyQueued(packets) = &mut load
        {
            self.insert_incumbent_init(index, peer, packets);
        }
        if !matches!(&load, ApplicationLoad::Refused(_)) {
            self.saved_item_ids = ids;
            if self.owner_rooms.is_some() {
                // Placement arms event 11 before the game frame increments. Schedule it 250 frames
                // from that same base, which also anchors player event 3 at frame + 1.
                if self.egress_frames.is_some() {
                    self.party_automap.place_at(index, self.game_frame);
                } else {
                    self.party_automap.place(index);
                }
                self.trade.admit(index, unit_id.get());
            }
            if let Some(world) = &mut self.walk_rooms {
                let owner = self.owner_rooms.as_ref().unwrap()[index]
                    .occupant
                    .as_ref()
                    .expect("committed player");
                world.place(
                    index,
                    peer,
                    walk_rooms::player(owner.unit_id),
                    owner.placement.room,
                );
            }
            if let Some(companion) = &mut self.companion {
                companion.admit_saved(index, &self.slots[index].save);
            }
            if let (Some(timer), Some(snapshot)) = (&mut self.act_timer, snapshot) {
                timer.note_bootstrap(index, peer, snapshot);
            }
        }
        Ok(load)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.ready_seat(peer).is_some()
    }

    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        let target = match *command {
            ClientMessage::Move(
                MoveCommand::WalkToUnit { unit_type, unit_id }
                | MoveCommand::RunToUnit { unit_type, unit_id },
            ) => {
                let run = matches!(command, ClientMessage::Move(MoveCommand::RunToUnit { .. }));
                self.start_ordinary_walk_to_unit(peer, frame, unit_type, unit_id, run);
                return Ok(());
            }
            ClientMessage::Move(MoveCommand::Walk(point) | MoveCommand::Run(point)) => point,
            ClientMessage::Cast(CastCommand {
                target: CastTarget::Point { x, y },
                ..
            }) => Position { x, y },
            _ => return Ok(()),
        };
        let index = self.ready_seat(peer).ok_or(None)?;
        let room = &mut self.owner_rooms.as_mut().expect("ready owner has a room")[index];
        let owner = room.occupant.as_mut().expect("ready room has an owner");
        owner.coordinate_movement.validate(
            frame,
            owner.unit_id,
            owner.placement.position,
            target,
        )?;
        // Validate the destination before starting walk (mode 2) or run (mode 3).
        if let ClientMessage::Move(MoveCommand::Walk(_) | MoveCommand::Run(_)) = command
            && let (Some(cursor), Some(seat)) = (&mut owner.ordinary_walk, &room.ordinary_walk)
            && self.walk_rooms.as_ref().is_none_or(|world| {
                world.reachable(
                    owner.placement.room,
                    room.prepared
                        .topology
                        .room_at([i64::from(target.x), i64::from(target.y)]),
                )
            })
        {
            let run = matches!(command, ClientMessage::Move(MoveCommand::Run(_)));
            let goal = ordinary_walk::WalkGoal::Point([target.x, target.y]);
            if cursor.start(frame, goal, run, seat) {
                owner.movement_mode = ordinary_walk_mode(run);
            } else if cursor.destination.is_none() {
                owner.movement_mode = OwnerMovementMode::Neutral;
            }
        }
        Ok(())
    }

    fn uses_ordinary_walk_timer(&self, peer: Peer) -> bool {
        self.ready_seat(peer).is_some_and(|index| {
            self.owner_rooms.as_ref().unwrap()[index]
                .ordinary_walk
                .is_some()
        })
    }

    fn tick_ready_owner(&mut self, peer: Peer, frame: u32) {
        let Some(index) = self.ready_seat(peer) else {
            return;
        };
        let room = &mut self.owner_rooms.as_mut().unwrap()[index];
        let Some(_) = &room.ordinary_walk else {
            return;
        };
        let owner = room.occupant.as_mut().expect("ready owner");
        let cursor = owner.ordinary_walk.as_mut().expect("qualified walker");
        // Use the target player's current position.
        let target = cursor.target_unit().and_then(|id| {
            self.owner_rooms.as_ref().unwrap().iter().find_map(|room| {
                let owner = room.occupant.as_ref()?;
                (owner.unit_id.get() == id).then_some(owner.placement.position)
            })
        });
        let room = &mut self.owner_rooms.as_mut().unwrap()[index];
        let seat = room.ordinary_walk.as_ref().expect("qualified seat");
        let owner = room.occupant.as_mut().expect("ready owner");
        let cursor = owner.ordinary_walk.as_mut().expect("qualified walker");
        // Keep the installed footprint and its owner/resident commit under the same guard.
        let mut collision = seat.collision.lock().unwrap();
        let position = cursor.tick(frame, seat, &mut collision, target);
        if let Some(world) = &mut self.walk_rooms {
            let old = owner.placement.room;
            let new = room
                .prepared
                .topology
                .room_at(position.map(i64::from))
                .expect("accepted installed cell");
            let unit = walk_rooms::player(owner.unit_id);
            if old != new {
                world.transfer(
                    peer,
                    unit,
                    old,
                    new,
                    Position {
                        x: position[0],
                        y: position[1],
                    },
                    cursor.current_mode(seat),
                );
                room.active_room = Some(new);
                owner.placement.room = new;
            }
            if cursor.dirty_at(frame) {
                world.mark_mode_dirty(new, unit);
            }
        }
        owner.placement.position = position;
        if cursor.destination.is_none() {
            owner.movement_mode = OwnerMovementMode::Neutral;
        }
    }

    fn advance_ready_owner(&mut self, peer: Peer, frame: u32, commands: &[ClientMessage]) {
        self.move_ready_owner(peer, frame, coordinate_walks(commands));
    }

    fn bind_ready_walk_target(
        &self,
        peer: Peer,
        frame: u32,
        unit_type: u32,
        unit_id: u32,
    ) -> Option<u64> {
        if unit_type != u32::from(UNIT_MONSTER) {
            return None;
        }
        let resident = self.visible_walk_resident(self.ready_seat(peer)?, peer, frame)?;
        (resident.target.unit_id.get() == unit_id).then_some(resident.target.publication)
    }

    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        self.move_ready_owner(peer, frame, walks.iter().copied());
    }

    fn observe_ready_peers(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        self.observe_ready_peers_with_budget(frame, peers, &|_| MAX_PAIRED_FRAME_REPLIES)
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let public_chat = self
            .public_chat
            .take()
            .filter(|(staged_frame, _)| *staged_frame == frame);
        let mut ready = [None; 2];
        for peer in peers {
            if let Some(index) = self.ready_seat(peer) {
                ready[index] = Some(peer);
            }
        }
        // Placement puts the entrant on its room's update list immediately. A ready observer can
        // see the entrant in the same pass, even before the entrant can observe others.
        let entering: [Option<Peer>; 2] = if self.egress_frames.is_some() {
            std::array::from_fn(|seat| {
                let peer = self.slots[seat].player.as_ref()?.peer?;
                (ready[seat].is_none() && self.ready_seat(peer) == Some(seat)).then_some(peer)
            })
        } else {
            [None; 2]
        };
        let Some(rooms) = &mut self.owner_rooms else {
            return Vec::new();
        };
        let budgets = ready.map(|peer| {
            peer.map_or(0, |peer| {
                remaining(peer.connection).min(MAX_PAIRED_FRAME_REPLIES)
            })
        });
        let mut egress = [None, None];
        let levels = self
            .slots
            .each_ref()
            .map(|slot| slot.player.as_ref().and_then(|player| player.roster_level));
        let mut snapshots = [None; 2];
        let mut snapshot_rooms = [None; 2];
        let mut target_walk_steps = [None; 2];
        let mut walk_observations = [None; 2];
        let mut old_centers = [None; 2];
        for (index, peer) in ready.into_iter().enumerate() {
            let Some(peer) = peer else { continue };
            let room = &mut rooms[index];
            let delta = if self.walk_rooms.is_some() {
                RoomDelta::default()
            } else {
                room.take_room_delta()
            };
            egress[index] = Some(RoomEgress::new(peer, delta));
            let owner = room.occupant.as_mut().expect("ready room has an owner");
            old_centers[index] = Some(owner.revealed_center);
            walk_observations[index] = owner
                .ordinary_walk
                .as_mut()
                .map(|cursor| cursor.observe(frame));
            target_walk_steps[index] = owner
                .target_walk_step
                .take()
                .filter(|(committed_frame, _)| *committed_frame == frame)
                .map(|(_, target)| target);
            let save = &self.slots[index].save;
            let [x, y] = owner.placement.position;
            snapshot_rooms[index] = Some(owner.placement.room);
            snapshots[index] = Some(PeerSnapshot {
                peer,
                unit_id: owner.unit_id,
                name: &save.name,
                class_id: save.class_id,
                roster_level: levels[index],
                position: Position { x, y },
            });
        }
        // The entering owners as visibility subjects only (see `entering`).
        let mut subjects = snapshots;
        let mut subject_rooms = snapshot_rooms;
        for (seat, peer) in entering.into_iter().enumerate() {
            let (Some(peer), Some(owner)) = (peer, rooms[seat].occupant.as_ref()) else {
                continue;
            };
            let save = &self.slots[seat].save;
            let [x, y] = owner.placement.position;
            subject_rooms[seat] = Some(owner.placement.room);
            subjects[seat] = Some(PeerSnapshot {
                peer,
                unit_id: owner.unit_id,
                name: &save.name,
                class_id: save.class_id,
                roster_level: levels[seat],
                position: Position { x, y },
            });
        }
        let recipients = ready.map(|peer| peer.is_some());
        // Self and positive-length shared edges make this relation symmetric.
        let in_view = match (rooms[0].active_room, rooms[1].active_room) {
            (Some(a), Some(b)) if Arc::ptr_eq(&rooms[0].prepared, &rooms[1].prepared) => {
                room_in_view(&rooms[0].prepared.topology, a, b)
            }
            _ => false,
        };
        // The resident still has its prior publications until its own observation below.
        let target_ids = if let Some(PairedEncounter::Resident(resident)) = &self.shared_encounter {
            let identity = resident.resident.identity();
            std::array::from_fn(|seat| {
                let target = target_walk_steps[1 - seat]?;
                let recipient = ready[seat]?;
                let mover = ready[1 - seat]?;
                (target.unit_id == identity.unit_id
                    && room_in_view(
                        &rooms[seat].prepared.topology,
                        snapshot_rooms[seat]?,
                        identity.room,
                    )
                    && resident.resident.walk_publication(mover, frame) == Some(target.publication)
                    && resident
                        .resident
                        .walk_publication(recipient, frame)
                        .is_some())
                .then_some(target.unit_id)
            })
        } else {
            [None; 2]
        };
        let mutually_visible = in_view
            && matches!(&self.shared_encounter, Some(PairedEncounter::Resident(resident))
                if resident.position_on_clear.is_some())
            && self.visibility.mutually_advertised(snapshots);
        let emote_sibling_visible = rooms[0].player_emotes_enabled
            && in_view
            && self.visibility.mutually_advertised(snapshots);
        let mut resident_replies = if let Some(world) = &mut self.walk_rooms {
            // Only ready viewers have an old center. Their room passes can already
            // initialize a placed entrant, without consuming its load advertisement.
            let old = self.visibility.walk_room_publications(snapshots, subjects, in_view);
            let init_modes = rooms.each_ref().map(PreparedOwnerRoom::current_walk_mode);
            world.observe(
                subjects,
                old_centers,
                subject_rooms,
                init_modes,
                old,
                &self.party,
                rooms,
            )
        } else {
            self.visibility.reconcile_subject_room_edges(
                &self.party,
                subjects,
                recipients,
                in_view,
                subject_rooms,
                target_ids,
                walk_observations,
                &|viewer, room| room_in_view(&rooms[0].prepared.topology, viewer, room),
            )
        };
        if let Some(PairedEncounter::OwnerBound(encounter)) = &mut self.shared_encounter {
            let placements = rooms
                .each_ref()
                .map(|room| room.occupant.as_ref().map(|occupant| occupant.placement));
            let viewers = std::array::from_fn(|seat| {
                let peer = ready[seat]?;
                let placement = placements[seat]?;
                Some(encounter.viewer(peer, placement, &rooms[seat].prepared.topology))
            });
            let prepared = &rooms[0].prepared;
            let blocked_latch = self.room_latch.as_ref().and_then(|latch| {
                Some(RoomPlacement {
                    room: latch.room(),
                    position: latch.blocked_point()?,
                })
            });
            let blocked_point = blocked_latch.map(|latch| latch.position);
            let can_step = |actor_room, position: [u16; 2]| {
                prepared.topology.room_at(position.map(i64::from)) == Some(actor_room)
                    && prepared.is_clear_subtile(position, blocked_point)
            };
            encounter.observe(
                viewers,
                placements,
                blocked_latch,
                can_step,
                &mut resident_replies,
            );
        }
        let mut latch_sound = [None, None];
        if let Some(latch) = &mut self.room_latch {
            let topology = &rooms[0].prepared.topology;
            let latch_room = latch.room();
            let viewers = std::array::from_fn(|seat| {
                Some(LatchViewer {
                    peer: ready[seat]?,
                    sees_room: room_in_view(topology, snapshot_rooms[seat]?, latch_room),
                })
            });
            latch_sound = latch.take_sound_cue(frame, viewers);
            resident_replies.extend(latch.observe(frame, viewers).into_iter().flatten());
        }
        for RoomReply {
            reply,
            edge,
            previous_room_update,
        } in resident_replies
        {
            if let Some(recipient) = ready
                .iter()
                .position(|peer| peer.is_some_and(|peer| peer.connection == reply.to))
                .and_then(|seat| egress[seat].as_mut())
            {
                if previous_room_update {
                    recipient.push_previous_room_update(reply.message);
                } else {
                    recipient.push(edge, reply.message);
                }
            }
        }
        // The AI callback selected its owner before client maintenance. Only a
        // surviving connection that still knows this resident can receive it.
        let quest_prompt = match &mut self.shared_encounter {
            Some(PairedEncounter::Resident(resident)) => resident.take_quest_prompt(
                frame,
                ready,
                snapshot_rooms,
                &rooms[0].prepared.topology,
            ),
            _ => None,
        };
        let resident_interaction_replies =
            if let Some(PairedEncounter::Resident(resident)) = &mut self.shared_encounter {
                resident.observe(
                    frame,
                    snapshots,
                    snapshot_rooms,
                    &rooms[0].prepared.topology,
                    &mut egress,
                    mutually_visible,
                )
            } else {
                [None, None]
            };
        if let Some(item) = &mut self.ground_item {
            let drop = matches!(
                &self.shared_encounter,
                Some(PairedEncounter::OwnerBound(encounter)) if encounter.is_defeated()
            );
            item.observe(
                frame,
                drop,
                ready,
                rooms,
                &self.slots,
                &self.validation,
                &mut egress,
            );
        }
        let mut replies = Vec::new();
        if let Some(timer) = &mut self.act_timer {
            // Both prepared seats belong to this act. Their room adjacency does not
            // determine whether an exact ready connection needs the current snapshot.
            replies.extend(ready.into_iter().enumerate().filter_map(|(seat, peer)| {
                let peer = peer?;
                Some(PeerReply {
                    to: peer.connection,
                    message: timer.ready_update(seat, peer)?,
                })
            }));
        }
        let object_room = match &self.shared_encounter {
            Some(PairedEncounter::TimedDoor(door)) => Some(door.room()),
            Some(PairedEncounter::RestoredShrine(shrine)) => Some(shrine.room),
            _ => None,
        };
        if let Some(object_room) = object_room {
            for (seat, recipient) in egress.iter_mut().enumerate() {
                if let (Some(peer), Some(room), Some(recipient)) =
                    (ready[seat], snapshot_rooms[seat], recipient)
                {
                    let in_view = room_in_view(&rooms[seat].prepared.topology, room, object_room);
                    let prior = replies
                        .iter()
                        .filter(|reply| reply.to == peer.connection)
                        .count();
                    let capacity = budgets[seat].saturating_sub(prior + recipient.record_count());
                    match &mut self.shared_encounter {
                        Some(PairedEncounter::TimedDoor(door)) => {
                            door.observe(seat, peer, in_view, capacity, recipient);
                        }
                        Some(PairedEncounter::RestoredShrine(shrine)) => {
                            shrine.observe(seat, peer, in_view, capacity, recipient);
                        }
                        _ => unreachable!("selected prepared object"),
                    }
                }
            }
        }
        if let Some(PairedEncounter::RestoredShrine(shrine)) = &mut self.shared_encounter {
            shrine.object.finish_clients();
        }
        for recipient in egress.into_iter().flatten() {
            recipient.append_to(&mut replies);
        }
        if let Some((seat, prompt)) = quest_prompt
            && replies.iter().filter(|reply| reply.to == prompt.to).count() < budgets[seat]
        {
            replies.insert(0, prompt);
        }

        let members = snapshots.map(|subject| subject.and_then(party::Member::from_snapshot));
        let overhead_blocked = |party: &party::Party, include_pending_clears| match members {
            [Some(first), Some(second)] => [
                party.foreign_overhead_blocked(first, second, include_pending_clears),
                party.foreign_overhead_blocked(second, first, include_pending_clears),
            ],
            _ => [false; 2],
        };
        // Established world observations have already used their share of the cap.
        let reply_counts = |replies: &[PeerReply]| {
            ready.map(|peer| {
                peer.map_or(0, |peer| {
                    replies
                        .iter()
                        .filter(|reply| reply.to == peer.connection)
                        .count()
                })
            })
        };
        let world_counts = reply_counts(&replies);
        let mut available: [usize; 2] =
            std::array::from_fn(|seat| budgets[seat].saturating_sub(world_counts[seat]));
        // A close commits independently of egress. Retain its update through a full
        // reply budget for the same ready in-view connection.
        if let Some(latch) = &mut self.room_latch {
            for (seat, available) in available.iter_mut().enumerate() {
                if *available != 0
                    && let Some(peer) = ready[seat]
                    && let Some(reply) = latch.take_close_update(seat, peer)
                {
                    replies.push(reply);
                    *available -= 1;
                }
            }
        }
        let views = self.overhead.commit(frame, ready);
        // Hold space for each due clear or display, including fresh text that a
        // pending relation clear could admit. A toggle cannot use its own effect
        // on this frame's display as the capacity needed for its reply batch.
        let demand =
            self.visibility
                .overhead_demand(snapshots, views, overhead_blocked(&self.party, true));
        let overhead_budget: [usize; 2] =
            std::array::from_fn(|seat| demand[seat].min(available[seat]));
        let roster_budget = std::array::from_fn(|seat| available[seat] - overhead_budget[seat]);
        let roster_replies = self.roster.reconcile(snapshots, levels, roster_budget);
        let dropped_events = self.roster.take_dropped_events();

        let seeds_complete = match members {
            [Some(first), Some(second)] => [
                self.roster.seeds_complete(first.peer, second.peer),
                self.roster.seeds_complete(second.peer, first.peer),
            ],
            _ => [false; 2],
        };
        let roster_counts = reply_counts(&roster_replies);
        let dropped_counts = reply_counts(&dropped_events);
        let party_budget = std::array::from_fn(|seat| {
            roster_budget[seat].saturating_sub(roster_counts[seat] + dropped_counts[seat])
        });
        let (party_replies, relation_committed) =
            self.party.reconcile(members, seeds_complete, party_budget);

        let overhead_replies = self.visibility.reconcile_overhead(
            snapshots,
            views,
            overhead_budget,
            overhead_blocked(&self.party, false),
        );
        // A committed relation queues its action replies before dirty overhead.
        // Keep the existing order when no relation committed.
        let trade_departure = self.trade.take_departure_replies();
        if self.egress_frames.is_some() {
            // Send roster changes before room updates. When a peer leaves, hold RemoveUnit until
            // the recipient's 0x5C roster row can precede it along with party and trade cleanup.
            let live: Vec<u32> = snapshots
                .iter()
                .flatten()
                .map(|subject| subject.unit_id.get())
                .collect();
            let (departed, world): (Vec<_>, Vec<_>) =
                std::mem::take(&mut replies).into_iter().partition(|reply| {
                    matches!(&reply.message, ServerMessage::RemoveUnit(removed)
                        if removed.unit_type == u8::from(PLAYER_UNIT_TYPE)
                            && !live.contains(&removed.unit_id))
                });
            let mut held = std::mem::take(&mut self.departure_removals);
            held.extend(departed);
            let recipients: Vec<ConnectionId> =
                ready.iter().flatten().map(|peer| peer.connection).collect();
            held.retain(|reply| recipients.contains(&reply.to));
            let left = |reply: &PeerReply| {
                let ServerMessage::RemoveUnit(removed) = &reply.message else {
                    return false;
                };
                roster_replies.iter().any(|row| {
                    row.to == reply.to
                        && matches!(&row.message, ServerMessage::PlayerLeft(left)
                            if left.unit_id == removed.unit_id)
                })
            };
            let (released, kept): (Vec<_>, Vec<_>) = held.into_iter().partition(left);
            self.departure_removals = kept;
            // Queue the type-3 leave event after cleanup and reason 0 before cleanup.
            let departure_events = self.roster.take_graceful_departure_events();
            let ordered = [
                roster_replies,
                party_replies,
                trade_departure,
                released,
                departure_events,
                world,
                overhead_replies,
            ];
            replies.extend(ordered.into_iter().flatten());
        } else {
            let ordered = if relation_committed {
                [roster_replies, party_replies, trade_departure, overhead_replies]
            } else {
                [overhead_replies, roster_replies, party_replies, trade_departure]
            };
            replies.extend(ordered.into_iter().flatten());
        }
        // Announce the disconnect before cleanup.
        replies.splice(0..0, dropped_events);
        if let Some((_, public_chat)) = public_chat {
            // Public messages use the same directed speech flags as overhead,
            // independent of room visibility. Both endpoints must still be ready.
            let blocked = overhead_blocked(&self.party, false);
            let used = reply_counts(&replies);
            let mut remaining: [usize; 2] =
                std::array::from_fn(|seat| budgets[seat].saturating_sub(used[seat]));
            for (sender, message) in public_chat {
                let Some(author) = ready.iter().position(|&peer| peer == Some(sender)) else {
                    continue;
                };
                for (seat, peer) in ready.into_iter().enumerate() {
                    let Some(peer) = peer else { continue };
                    if remaining[seat] == 0 || (seat != author && blocked[seat]) {
                        continue;
                    }
                    replies.push(PeerReply {
                        to: peer.connection,
                        message: ServerMessage::Chat(message.clone()),
                    });
                    remaining[seat] -= 1;
                }
            }
        }
        let used = reply_counts(&replies);
        let remaining = std::array::from_fn(|seat| budgets[seat].saturating_sub(used[seat]));
        let subjects = std::array::from_fn(|seat| {
            let snapshot: PeerSnapshot<'_> = snapshots[seat]?;
            Some(party_automap::AutomapSubject {
                peer: snapshot.peer,
                unit_id: snapshot.unit_id.get(),
                party_id: self.party.party_id(snapshot.peer, snapshot.unit_id),
                life_percent: self.slots[seat]
                    .player
                    .as_ref()
                    .and_then(|player| player.life_percent),
                area: u16::from(snapshot_rooms[seat]?.area),
                position: snapshot.position,
            })
        });
        replies.extend(self.party_automap.observe(frame, subjects, remaining));
        // Give every existing producer its normal admission and ordering first.
        if let Some(companion) = self
            .companion
            .as_mut()
            .and_then(PreparedCompanionAdmission::active_mut)
        {
            let seat = companion.seat();
            if let Some(peer) = ready[seat] {
                let available = budgets[seat].saturating_sub(reply_counts(&replies)[seat]);
                let mut recipient = RoomEgress::new(peer, RoomDelta::default());
                companion.stage(peer, &mut recipient, available, |id| {
                    match &self.shared_encounter {
                        Some(PairedEncounter::OwnerBound(encounter)) => encounter.uses_unit_id(id),
                        Some(PairedEncounter::Resident(resident)) => {
                            resident.resident.identity().unit_id == id
                        }
                        Some(PairedEncounter::TimedDoor(_) | PairedEncounter::RestoredShrine(_))
                        | None => false,
                    }
                });
                recipient.append_to(&mut replies);
            }
        }
        // An optional cue uses only spare capacity on its due frame.
        for (seat, reply) in latch_sound.into_iter().enumerate() {
            if let Some(reply) = reply
                && replies.iter().filter(|other| other.to == reply.to).count() < budgets[seat]
            {
                replies.push(reply);
            }
        }
        // Resident interaction replies use spare capacity after the existing producers.
        for (seat, reply) in resident_interaction_replies.into_iter().enumerate() {
            if let Some(reply) = reply
                && reply_counts(&replies)[seat] < budgets[seat]
            {
                replies.push(reply);
            }
        }
        if rooms[0].player_emotes_enabled {
            let used = reply_counts(&replies);
            let spare = std::array::from_fn(|seat| budgets[seat].saturating_sub(used[seat]));
            player_emote::observe(rooms, snapshots, emote_sibling_visible, spare, &mut replies);
        }
        replies
    }

    fn take_resident_clear_position(&mut self, frame: u32) -> Option<ResidentClearPosition> {
        let Some(PairedEncounter::Resident(resident)) = &mut self.shared_encounter else {
            return None;
        };
        let (staged_frame, position) = resident.position_on_clear.as_mut()?.pending.take()?;
        (frame == staged_frame).then_some(position)
    }

    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        !self.is_player_emote_reply(message)
            && !matches!(&self.shared_encounter, Some(PairedEncounter::Resident(resident))
                if resident.is_interaction_reply(message))
            && !self
                .room_latch
                .as_ref()
                .is_some_and(|latch| latch.is_sound_cue(message))
            && !matches!(&self.shared_encounter, Some(PairedEncounter::Resident(resident))
                if resident.is_quest_prompt(message))
    }

    fn queue_active_pongs(&self, _peer: Peer) -> bool {
        true
    }

    fn overhead_requires_load_complete(&self) -> bool {
        true
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        true
    }

    fn advance_with_clock(
        &mut self,
        frame: u32,
        inputs: &[PeerInput],
        elapsed_millis: &dyn Fn() -> u64,
    ) -> io::Result<Vec<PeerReply>> {
        self.advance_timed_door(frame, inputs, Some(elapsed_millis))?;
        self.trade.sample_clock(elapsed_millis());
        self.advance(frame, inputs)
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        // A direct timer-only advance also services the door. The shared frame
        // guard skips this pass when the clock-aware host has already run it.
        self.advance_timed_door(frame, inputs, None)?;
        self.advance_restored_shrine(frame)?;
        self.party_automap.advance(frame)?;
        if let Some(world) = &mut self.walk_rooms {
            world.populate();
        }
        if let Some(world) = self
            .owner_rooms
            .iter()
            .flatten()
            .find_map(|room| room.occupant.as_ref().and(room.generated_floor.as_ref()))
        {
            world.populate();
        }
        if let Some(timer) = &mut self.act_timer {
            timer.advance(frame)?;
        }
        if let Some(latch) = &mut self.room_latch
            && latch.begin_frame(frame)?
        {
            latch.close_if_due(|latch_room, position| {
                self.owner_rooms
                    .iter()
                    .flatten()
                    .filter_map(|room| room.occupant.as_ref())
                    .any(|owner| {
                        owner.placement.room == latch_room && owner.placement.position == position
                    })
            });
        }
        if let Some(item) = &mut self.ground_item {
            item.begin_frame(frame, inputs)?;
        }
        match &mut self.shared_encounter {
            Some(PairedEncounter::OwnerBound(encounter)) => encounter.begin_frame(frame, inputs)?,
            Some(PairedEncounter::Resident(resident)) => {
                if resident.begin_frame(frame, inputs.is_empty())?
                    && let (Some(prompt), Some(rooms)) =
                        (&mut resident.quest_prompt, &self.owner_rooms)
                {
                    prompt.advance(
                        frame,
                        &resident.resident,
                        resident.position,
                        rooms,
                        &self.slots,
                        &self.quest_game,
                    )?;
                }
            }
            Some(PairedEncounter::TimedDoor(_) | PairedEncounter::RestoredShrine(_)) | None => {}
        }
        let mut staged = [const { None }; 2];
        let mut public_chat = Vec::new();
        // Queue trade replies at ingress and run player event 13 with this frame's timers.
        let mut trade_replies = Vec::new();
        self.trade.note_frame(frame);
        for input in inputs {
            let index = character_slot_index(input.peer.identity)?;
            if let ClientMessage::OverheadMessage(command) = &input.message
                && self.ready_seat(input.peer).is_some()
                && let Some(message) = overhead::check_overhead(command)
            {
                staged[index] = Some((input.peer, message));
            }
            // Resolve the target against this sender's previously queued roster.
            // The after-movement pass rechecks both connections before applying it.
            match &input.message {
                ClientMessage::Party(command) => {
                    let other = self.roster.actionable_other(input.peer);
                    if let Some((author, other)) = self.ready_party_pair(input.peer, other) {
                        self.party.stage(author, other, command);
                    }
                }
                ClientMessage::SquelchHostile(command) => {
                    let other = self.roster.published_other(input.peer);
                    if let Some((author, other)) = self.ready_party_pair(input.peer, other) {
                        self.party.stage_relation(author, other, command);
                    }
                }
                ClientMessage::CharacterPhrase(command) if input.load_complete_written => {
                    self.stage_player_emote(input.peer, command.sound);
                }
                ClientMessage::Interact(command)
                    if input.load_complete_written && command.unit_type == 0 =>
                {
                    if self.ready_seat(input.peer).is_some() {
                        let traders =
                            Self::traders(&self.slots, self.owner_rooms.as_ref(), &self.validation);
                        self.trade
                            .interact(index, command.unit_id, &traders, &mut trade_replies);
                    }
                }
                ClientMessage::UiButton(command) if input.load_complete_written => {
                    if self.ready_seat(input.peer).is_some() {
                        let gold = u32::from(command.param_low)
                            | (u32::from(command.param_high) << 16);
                        let traders =
                            Self::traders(&self.slots, self.owner_rooms.as_ref(), &self.validation);
                        self.trade.click_button(
                            index,
                            command.button,
                            gold,
                            frame,
                            &traders,
                            &mut trade_replies,
                        );
                    }
                }
                ClientMessage::Interact(command) if input.load_complete_written => {
                    if self.ready_seat(input.peer).is_some()
                        && let Some(PairedEncounter::Resident(resident)) =
                            &mut self.shared_encounter
                    {
                        resident.stage_interaction(index, input.peer, frame, command);
                    }
                }
                ClientMessage::Chat(command)
                    if public_chat.len() < 2 * MAX_PAIRED_FRAME_REPLIES =>
                {
                    if let Some(message) = self.public_chat_message(input.peer, command) {
                        public_chat.push((input.peer, message));
                    }
                }
                _ => {}
            }
            self.slots[index].apply_command(Some(input.peer), &input.message);
        }
        if self.owner_rooms.is_some() {
            self.overhead.stage(frame, staged);
        }
        self.public_chat = (!public_chat.is_empty()).then_some((frame, public_chat));
        if self.trade.has_timers() {
            let traders = Self::traders(&self.slots, self.owner_rooms.as_ref(), &self.validation);
            self.trade.advance(frame, &traders, &mut trade_replies);
        }
        Ok(trade_replies)
    }

    fn ready_output_receipt(
        &mut self,
        peer: Peer,
        messages: &[ServerMessage],
    ) -> Option<Sender<()>> {
        self.ground_item
            .as_mut()?
            .ready_output_receipt(peer, messages)
    }

    fn fixed_peer_unlinked(&mut self, peer: Peer) {
        // An unlink without a known cause announces no departure event.
        self.retire_departed(peer, DepartureCause::Other, false);
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
        self.retire_departed(peer, cause, true);
    }

    fn fixed_peer_lost(&mut self, peer: Peer) {
        // Queue the type-0 disconnect event before cleanup removes the unit from view.
        if let Ok(seat) = character_slot_index(peer.identity) {
            self.roster.announce_dropped(peer, &self.slots[seat].save.name);
        }
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        let index = character_slot_index(peer.identity)?;
        // Save before removal and release the seat even if the write fails.
        let written = self.write_persisted_save(index, peer, true);
        if let Some(world) = &mut self.walk_rooms {
            world.release(index, peer);
        }
        self.slots[index].release(
            peer,
            self.owner_rooms.as_mut().map(|rooms| &mut rooms[index]),
        );
        if let Some(PairedEncounter::OwnerBound(encounter)) = &mut self.shared_encounter {
            encounter.retire(peer);
        }
        if let Some(companion) = self
            .companion
            .as_mut()
            .and_then(PreparedCompanionAdmission::active_mut)
        {
            companion.retire(peer);
        }
        written
    }
}

/// A save of versions 0x5C to 0x5F rewritten as a version-96 save; other saves unchanged.
fn rewrite_old_save(bytes: Vec<u8>, archives: &mut DataSource) -> io::Result<Vec<u8>> {
    if !old_save::is_rewritten_version(&bytes) {
        return Ok(bytes);
    }
    let tables = old_save::OldSaveTables::read(archives)?;
    let items = read_item_save_tables(archives)?;
    let hirelings = if bytes.len() >= HEADER_LEN && header_merc_present(&bytes) {
        read_hirelings(archives)?
    } else {
        None
    };
    old_save::rewrite(&bytes, &tables, &items, hirelings.as_ref()).map_err(old_save::Refusal::into_io)
}

fn read_hirelings(archives: &mut DataSource) -> io::Result<Option<HirelingTables>> {
    let strings = crate::data_source::strings::StringIds::for_game(archives).map_err(io::Error::other)?;
    let tables = HirelingTables::load(archives, &strings);
    if archives.is_native_d2r() {
        tables.map(Some)
    } else {
        Ok(tables.ok())
    }
}

fn header_merc_present(bytes: &[u8]) -> bool {
    bytes[0xb3..0xb9].iter().chain(&bytes[0xbb..0xbf]).any(|&byte| byte != 0)
}

/// A saved seed, name or experience requests a hireling. Without a matching level-one
/// row no unit is created, so the expansion tail has no hireling inventory. Keep the
/// header-based layout for data sources that cannot supply the lookup tables.
fn discard_unknown_hireling(bytes: &mut [u8], tables: Option<&HirelingTables>) -> bool {
    let Some(tables) = tables else { return false };
    let id = u16::from_le_bytes([bytes[0xb9], bytes[0xba]]);
    let expansion = bytes[0x24] & EXPANSION_STATUS != 0;
    if !header_merc_present(bytes) || tables.text(expansion, i32::from(id), 1).is_some() {
        return false;
    }
    bytes[0xaf..0xbf].fill(0);
    true
}

fn read_excel(archives: &mut DataSource, name: &str) -> io::Result<Table> {
    let path = format!(r"data\global\excel\{name}");
    let member = archives
        .read(&path)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path))?;
    Ok(Table::parse(name, &member.bytes))
}

/// The save-form item decoder tables of the installed data (the trade copy's save stream).
pub(crate) fn read_item_save_tables(archives: &mut DataSource) -> io::Result<ItemSaveTables> {
    let stat_cost = stat_cost_bin::read(archives)?;
    let item_types = read_excel(archives, "itemtypes.txt")?;
    let weapons = read_excel(archives, "weapons.txt")?;
    let armor = read_excel(archives, "armor.txt")?;
    let misc = read_excel(archives, "misc.txt")?;
    ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Inspect the initialized version-96 base and changed words from an installed table.
pub fn inspect_saved_stats_from_archives(
    bytes: &[u8],
    archives: &mut DataSource,
) -> io::Result<SavedStats> {
    let stat_cost = stat_cost_bin::read(archives)?;
    inspect_saved_stats(bytes, &stat_cost)
}

fn inspect_saved_stats(bytes: &[u8], stat_cost: &Table) -> io::Result<SavedStats> {
    let header = SaveHeader::parse(bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if header.status & NEW_CHARACTER_STATUS != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "saved stats require an initialized character",
        ));
    }
    SavedStatSchema::from_table(stat_cost)?.inspect(bytes)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{self, Cursor},
        num::{NonZeroU32, NonZeroU64},
    };

    use d2_save::save_sections::{CharStat, SAVED_SKILL_COUNT_OFFSET, STATS_OFFSET, encode_stats};

    use super::{
        CharacterSectionError, CountedCharacterSections, GOLD_STAT, HEADER_LEN, LOCAL_SAVE_LIMIT,
        DataSource, LevelTable, NORMAL_DIFFICULTY, PreparedActorCue, PreparedActorCueSpec,
        PreparedEncounterRewardSpec, PreparedPresetVariant, PreparedResidentStateStatSpec,
        PreparedRoom, PreparedRoomSpec, STRENGTH_STAT, SavedStatSchema, Table, TargetReward,
        authored_reward_attribute, has_neutral_vital_stats, read_local_save,
    };
    use crate::tile_collision::authored_adjacent_room_archives;

    #[test]
    fn gold_fixups_clear_only_final_negative_layer_zero_writes() {
        let schema = SavedStatSchema::from_table(&Table::parse(
            "itemstatcost.txt",
            b"ID\tSaved\tCSvBits\tCSvParam\tCSvSigned\n12\t1\t7\t0\t0\n14\t1\t8\t3\t1\n15\t1\t32\t3\t0\n",
        ))
        .unwrap();
        let word = |id, param, value| CharStat { id, param, value };
        let mut stats = [
            word(12, 0, 1),
            word(14, 0, 100),
            word(15, 0, 200),
            word(14, 0, 0xff),
            word(15, 0, u32::MAX),
            word(14, 1, 25),
            word(15, 1, 50),
        ];
        let mut expected = stats.clone();
        expected[3].value = 0;
        expected[4].value = 0;
        assert!(super::clear_invalid_gold(&mut stats, &schema));
        assert_eq!(stats, expected);
        assert!(!super::clear_invalid_gold(&mut stats, &schema));
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn open_host_clears_new_on_starters_reuploaded_to_the_same_slot() {
        use super::{
            CharacterAdmission, CharacterSave, NEW_CHARACTER_STATUS, PreparedCharacterTables,
        };
        use crate::session::{Application, ApplicationLoad};
        use d2_items::item_codec::F_NEW;
        use d2_save::save_header::checksum;

        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
        let mut archives = DataSource::open_legacy(&root, true).unwrap();
        let tables = PreparedCharacterTables::read(&mut archives).unwrap();
        let template = tables.empty_save("Saver", 0, true).unwrap();
        let mut upload = template[..HEADER_LEN].to_vec();
        upload[0x24] |= NEW_CHARACTER_STATUS;
        upload[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        upload[12..16].fill(0);
        let sum = checksum(&upload);
        upload[12..16].copy_from_slice(&sum.to_le_bytes());

        let (_, save) = CharacterSave::parse(template, 0, 0).unwrap();
        let mut host =
            CharacterAdmission::from_tables(save, &tables, NORMAL_DIFFICULTY, None).unwrap();
        host.host_open_game().unwrap();
        for created in [true, false] {
            assert_eq!(host.load_network_save(&upload).unwrap(), Ok(()));
            assert!(!matches!(host.load().unwrap(), ApplicationLoad::Refused(_)));
            upload = host.network_save().unwrap().unwrap();
            host.save().unwrap();

            let (_, items) = tables.player_items(&upload).unwrap();
            assert!(!items.is_empty());
            for item in items {
                assert_eq!(item.flags & F_NEW != 0, created);
            }
        }
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn long_stat_admission_roundtrips_final_gold_bank_and_level() {
        use super::{CharacterAdmission, PreparedCharacterTables};
        use crate::{save_transfer::UploadGameSpec, session::ApplicationLoad};
        use d2_save::save_header::checksum;

        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
        let mut archives = DataSource::open_legacy(&root, true).unwrap();
        let tables = PreparedCharacterTables::read(&mut archives).unwrap();
        let spec = UploadGameSpec {
            char_name: "Saver",
            expansion: true,
            hardcore: false,
            difficulty: 0,
            ladder: false,
            is_bnet: false,
        };
        let unit = NonZeroU32::new(1).unwrap();
        let widths = |id| tables.validation.stat_schema.widths(id);
        let template = tables.empty_save(spec.char_name, 0, true).unwrap();
        let sections = CountedCharacterSections::parse(&template, widths).unwrap();
        let skills_at = sections.items_offset - sections.skill_ranks.len() - 2;
        let word = |id, value| CharStat { id, param: 0, value };
        for version in [0x5f_u32, 0x60] {
            // Each triple is level, carried gold and bank gold. The header stays at level one.
            for (first, last, expected) in [
                ([1, 100, 300], [2, 200, 400], [2, 200, 400]),
                ([1, 20_000, 2_500_001], [2, 20_000, 2_500_000], [2, 20_000, 2_500_000]),
                ([1, 10_001, 300], [1, 200, 2_500_001], [1, 200, 0]),
                ([2, 100, 300], [1, 10_001, 2_500_001], [1, 0, 0]),
                ([1, 100, 300], [1, 0, 0], [1, 0, 0]),
                ([2, 100, 300], [0, 200, 400], [0, 0, 400]),
            ] {
                let mut bytes = template.clone();
                let stats = [first, last].map(|[level, gold, bank]| {
                    [word(12, level), word(14, gold), word(15, bank)]
                });
                let block = encode_stats(stats.as_flattened(), widths).unwrap();
                bytes.splice(STATS_OFFSET..skills_at, block);
                bytes[4..8].copy_from_slice(&version.to_le_bytes());
                let size = bytes.len() as u32;
                bytes[8..12].copy_from_slice(&size.to_le_bytes());
                let sum = checksum(&bytes);
                bytes[12..16].copy_from_slice(&sum.to_le_bytes());

                for pass in 0..2 {
                    let mut admission = CharacterAdmission::from_network_save(&bytes, &spec, &tables)
                        .unwrap()
                        .unwrap();
                    let load = admission.load_for_peer(unit).unwrap();
                    assert!(!matches!(load, ApplicationLoad::Refused(_)));
                    let player = admission.live_player(unit).unwrap();
                    assert_eq!(
                        [i32::from(player.client.level), player.gold, player.gold_bank],
                        expected,
                        "version {version:#x}, pass {pass}, {first:?} then {last:?}",
                    );
                    assert_eq!(player.client.unit.unwrap().gold, player.gold as u32);
                    if pass == 0 {
                        bytes = admission.network_save().unwrap().unwrap();
                        assert_eq!(bytes[0x2b], expected[0] as u8);
                    }
                }
            }
        }
    }

    #[test]
    fn authored_strength_reward_uses_native_exclusive_widths_and_earns_once() {
        for (value, wire) in [
            (254, &[0x1d, 0, 0xfe][..]),
            (255, &[0x1e, 0, 0xff, 0]),
            (65_534, &[0x1e, 0, 0xfe, 0xff]),
            (65_535, &[0x1f, 0, 0xff, 0xff, 0, 0]),
            (0x8000_0000, &[0x1f, 0, 0, 0, 0, 0x80]),
        ] {
            assert_eq!(
                authored_reward_attribute(STRENGTH_STAT, value).encode(),
                wire
            );
        }
        for (value, wire) in [
            (255, &[0x1e, 14, 0xff, 0][..]),
            (65_534, &[0x1e, 14, 0xfe, 0xff]),
            (65_535, &[0x1f, 14, 0xff, 0xff, 0, 0]),
        ] {
            assert_eq!(
                authored_reward_attribute(GOLD_STAT as u8, value).encode(),
                wire
            );
        }

        let spec = PreparedEncounterRewardSpec {
            stat_id: 0,
            packed_value: 77,
        };
        let mut reward = TargetReward::Awaiting {
            spec,
            live: Some(authored_reward_attribute(STRENGTH_STAT, spec.packed_value)),
        };
        let mut replies = Vec::new();
        reward.earn(&mut replies);
        reward.earn(&mut replies);
        let [packet] = replies.as_slice() else {
            panic!("expected exactly one live strength reward");
        };
        assert_eq!(packet.encode(), [0x1d, 0, 0x4d]);
        assert!(matches!(
            reward,
            TargetReward::Earned(reward) if reward.stat_id == 0 && reward.packed_value == 77
        ));
    }

    #[test]
    fn prepared_actor_cue_validates_the_marker_without_binding_an_owner() {
        let directory = authored_adjacent_room_archives();
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let town = LevelTable::read(&mut archives)
            .unwrap()
            .starting_town(&[0; HEADER_LEN], NORMAL_DIFFICULTY)
            .unwrap();
        let prepared = PreparedRoom::read(
            &mut archives,
            false,
            &town,
            PreparedRoomSpec {
                variant: PreparedPresetVariant::Explicit(4),
                crop: [0..2, 0..1],
                tile_origin: [17, 23],
                entry: [87, 118],
                blocking_mask: 0x80,
                act: None,
                single_room_neighborhood: false,
                encounter: None,
            },
            Some(&[[0..1, 0..1], [1..2, 0..1]]),
        )
        .unwrap();
        let caster = NonZeroU32::new(37).unwrap();
        let cue = PreparedActorCueSpec {
            frame: NonZeroU64::MIN,
            skill: 0x1234,
            level: 7,
            marker_position: [94, 118],
            marker_unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
            marker_class_id: 3,
            marker_hold_after_cue: None,
        };
        let marker = PreparedActorCue::prepare(&prepared, cue, caster)
            .unwrap()
            .marker;
        assert_eq!(marker.room.tile, [18, 23]);
        assert_eq!(marker.position, [94, 118]);

        let duplicate = PreparedActorCueSpec {
            marker_unit_id: caster,
            ..cue
        };
        let error = PreparedActorCue::prepare(&prepared, duplicate, caster)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            "prepared actor cue marker GUID must differ from the caster"
        );

        for marker_position in [[-1, 118], [65_536, 118], [95, 118], [90, 115]] {
            let cue = PreparedActorCueSpec {
                marker_position,
                ..cue
            };
            let error = PreparedActorCue::prepare(&prepared, cue, caster)
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                error.to_string(),
                "prepared actor cue marker must be on a clear wire-representable point in the prepared rooms"
            );
        }
    }

    #[test]
    fn prepared_resident_state_stat_checks_signed_parameters_and_full_unsigned_bits() {
        let table = Table::parse(
            "itemstatcost.txt",
            b"ID\tSend Bits\tSend Param Bits\tSigned\n39\t5\t3\t1\n40\t32\t0\t0\n41\t0\t0\t0\n",
        );
        let unit_id = NonZeroU32::new(0x1122_3344).unwrap();
        let state = 0x2a;
        let prepare = |stat, param, value| {
            PreparedResidentStateStatSpec { stat, param, value }.prepare(&table, unit_id, state)
        };

        let signed = prepare(39, 5, -7).unwrap();
        assert_eq!(
            signed.activation.encode(),
            [
                0xa8, 1, 0x44, 0x33, 0x22, 0x11, 12, 0x2a, 0x27, 0x9a, 0xff, 3
            ],
        );
        assert_eq!(
            signed.snapshot.encode(),
            [
                0xaa, 1, 0x44, 0x33, 0x22, 0x11, 13, 0x2a, 0x4f, 0x34, 0xff, 0xff, 7
            ],
        );
        let unsigned = prepare(40, 0, i64::from(u32::MAX)).unwrap();
        assert_eq!(
            unsigned.activation.encode(),
            [
                0xa8, 1, 0x44, 0x33, 0x22, 0x11, 15, 0x2a, 0x28, 0xfe, 0xff, 0xff, 0xff, 0xff, 3
            ],
        );

        for (stat, param, value) in [
            (39, 8, 0),
            (39, 0, -17),
            (39, 0, 16),
            (40, 0, -1),
            (40, 0, i64::from(u32::MAX) + 1),
            (41, 0, 0),
            (42, 0, 0),
            (0x1ff, 0, 0),
        ] {
            let error = prepare(stat, param, value).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn authored_vital_stat_metadata_requires_explicit_neutral_cells() {
        let neutral = |bytes: &[u8]| has_neutral_vital_stats(&Table::parse("itemstatcost.txt", bytes));
        assert!(neutral(b"ID\top\tFMin\tFCallback\n6\t0\t0\t\n172\t\t0\t0\n"));
        for bytes in [
            b"ID\top\n6\t0\n".as_slice(),
            b"ID\top\tfmin\tfcallback\n6\t0\t0\n",
            b"ID\top\tfmin\tfcallback\n6\t0\t0\t0\n172\t1\t0\t0\n",
            b"ID\top\tfmin\tfcallback\n6\t0\t1\t0\n",
            b"ID\top\tfmin\tfcallback\n6\t0\t0\t1\n",
            b"ID\top\tfmin\tfcallback\tOp\n6\t0\t0\t0\t0\n",
        ] {
            assert!(!neutral(bytes));
        }
    }

    #[test]
    fn target_reward_preflight_leaves_skill_refusal_to_admission() {
        let schema = SavedStatSchema::from_table(&Table::parse(
            "itemstatcost.txt",
            b"ID\tCSvBits\tCSvParam\n0\t10\t0\n",
        ))
        .unwrap();
        let mut bytes = vec![0; STATS_OFFSET];
        bytes[SAVED_SKILL_COUNT_OFFSET] = 1;
        bytes.extend_from_slice(b"gf\x00\x54\xf8\x0fxx\x03");
        let reward = PreparedEncounterRewardSpec {
            stat_id: 0,
            packed_value: 77,
        };

        assert!(matches!(
            reward.prepare(&bytes, &schema).unwrap(),
            TargetReward::Awaiting { live: None, .. }
        ));
        assert_eq!(&bytes[STATS_OFFSET..], b"gf\x00\x54\xf8\x0fxx\x03");
        assert!(matches!(
            CountedCharacterSections::parse(&bytes, |id| schema.widths(id)),
            Err(CharacterSectionError::Skills(_))
        ));
    }

    #[test]
    fn local_save_reader_stops_at_the_size_sentinel() {
        let source: Vec<_> = (0_u8..=u8::MAX)
            .cycle()
            .take(LOCAL_SAVE_LIMIT + 512)
            .collect();
        for len in [LOCAL_SAVE_LIMIT - 1, LOCAL_SAVE_LIMIT] {
            let file = &source[..len];
            assert_eq!(read_local_save(file).unwrap(), file);
        }
        for len in [LOCAL_SAVE_LIMIT + 1, source.len()] {
            let mut file = Cursor::new(&source[..len]);
            let error = read_local_save(&mut file).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(file.position(), (LOCAL_SAVE_LIMIT + 1) as u64);
        }
    }
}

    /// In town, running keeps its mode and walking uses TownWalk.
fn ordinary_walk_mode(run: bool) -> OwnerMovementMode {
    if run {
        OwnerMovementMode::Run
    } else {
        OwnerMovementMode::TownWalk
    }
}

impl PairedCharacterAdmission {
    /// Walk and run requests (0x02 and 0x04) can target only seated players in the same act within
    /// the 0x32 coordinate limit. Ignore invalid requests without replying.
    fn start_ordinary_walk_to_unit(
        &mut self,
        peer: Peer,
        frame: u32,
        unit_type: u32,
        unit_id: u32,
        run: bool,
    ) {
        if unit_type >= 6 {
            return;
        }
        let Some(index) = self.ready_seat(peer) else {
            return;
        };
        let Some(rooms) = self.owner_rooms.as_mut() else {
            return;
        };
        if rooms[index].ordinary_walk.is_none() {
            return;
        }
        let found = (unit_type == u32::from(PLAYER_UNIT_TYPE))
            .then(|| {
                rooms.iter().find_map(|room| {
                    let owner = room.occupant.as_ref()?;
                    (owner.unit_id.get() == unit_id).then_some(owner.placement.position)
                })
            })
            .flatten();
        let Some(position) = found else {
            return;
        };
        let room = &mut rooms[index];
        let owner = room.occupant.as_mut().expect("ready room has an owner");
        let [x, y] = owner.placement.position;
        if x.abs_diff(position[0]) > 0x32 || y.abs_diff(position[1]) > 0x32 {
            return;
        }
        let (Some(cursor), Some(seat)) = (&mut owner.ordinary_walk, &room.ordinary_walk) else {
            return;
        };
        let goal = ordinary_walk::WalkGoal::Player { unit_id, position };
        if cursor.start(frame, goal, run, seat) {
            owner.movement_mode = ordinary_walk_mode(run);
        } else if cursor.destination.is_none() {
            owner.movement_mode = OwnerMovementMode::Neutral;
        }
    }
}
