//! Quest callbacks queue world changes as typed [`Request`] values in [`super::Quests::requests`]
//! in issue order. When a callback needs a new unit's ID immediately, it calls [`Seeds::spawn`]. A
//! synchronous world returns the unit. Otherwise the caller records [`Request::Spawn`] and handles
//! the missing result as a failed spawn.

use crate::seed::Seed;

/// Unit types used in world requests.
pub mod unit {
    pub const PLAYER: u8 = 0;
    pub const MONSTER: u8 = 1;
    pub const OBJECT: u8 = 2;
    pub const MISSILE: u8 = 3;
    pub const ITEM: u8 = 4;
    pub const TILE: u8 = 5;
}

/// A unit a request names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnitRef {
    pub unit_type: u8,
    pub guid: u32,
}

/// A unit creation the quest code makes (and may read the result of).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spawn {
    /// Place rescued Cain using the current town marker and its room.
    TownCain { marker: u32 },
    /// Create the town cage in the nearby room containing Cain's actual position.
    TownCainCage { cain: u32 },
    /// Place a monster near the requested coordinates, optionally resurrecting it.
    MonsterNear { class: i32, room: Option<u32>, x: i32, y: i32, resurrect: bool },
    /// Place a monster in a room using the specified search radius and spawn flags.
    MonsterAt { class: i32, room: Option<u32>, x: i32, y: i32, mode: u8, radius: i32, flags: i32 },
    /// Spawn a monster at another unit.
    MonsterAtUnit { at: UnitRef, class: i32, mode: u8 },
    /// Spawn a superunique by its `hcIdx` in the SuperUniques table.
    SuperUnique { super_unique: i32, room: Option<u32>, x: i32, y: i32 },
    /// Place an object in its initial animation mode.
    Object { class: i32, room: Option<u32>, x: i32, y: i32, mode: u8 },
    /// Create a portal of the requested class leading to `level`.
    Portal { class: i32, room: Option<u32>, x: i32, y: i32, level: i32, mode: u8 },
    /// Drop an item near `at`.
    ItemDrop { at: UnitRef, code: u32, level: i32, quality: u8 },
    /// Create a missile owned by the source unit at the target coordinates.
    Missile { class: i32, source: UnitRef, x: i32, y: i32 },
    /// Spawn a unique pack of the given class somewhere in the room.
    UniquePack { class: i32, room: Option<u32> },
    /// Find a position using the size, collision mask and distance before applying `inner`.
    Found { size: i32, mask: u32, distance: i32, inner: Box<Spawn> },
}

/// What a quest callback asks of the rest of the server (in call order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Grant one quest skill point.
    NewSkills { client: usize },
    /// Add to a player's stat for a reward such as stat points, experience, resistance or life.
    AddStat { client: usize, stat: u16, value: i32 },
    /// Set a player stat to an absolute value.
    SetStat { unit: UnitRef, stat: u16, value: i32 },
    /// Attach a sound for the player alone or for everyone seeing the player.
    Sound { client: usize, sound: u16, only_self: bool },
    /// Attach a sound event to another unit.
    UnitSound { unit: UnitRef, sound: u16 },
    /// Send the save file to the client.
    SaveFile,
    /// Save each client's Eve of Destruction word at the kill or after the operator's travel.
    SaveBaal { operator: Option<usize>, words: Vec<(usize, u16)> },
    /// Remove the client from the game.
    LeaveServer,
    /// Initialize the destination level for an act transition.
    InitLevel { client: usize, level: i32 },
    /// Move the player to `level`. The spawn mode is 0 for forward travel and 5 for return travel.
    Warp { client: usize, level: i32, mode: i32, object: Option<UnitRef> },
    /// Run the travel NPC's quest hook after the preceding warp, even if the act has to load.
    ActTransition { client: usize, npc: super::Target },
    /// Close the live target before the Classic ending.
    CancelInteraction { client: usize },
    /// Send the ending notice after cancellation and any return to the fortress.
    TerrorsEndNotice { client: usize, just_completed: bool },
    /// An expansion portal silently clears the interaction before its cinematic.
    ClearInteraction { client: usize },
    /// Begin darkness in Act II.
    TaintedSunBegin,
    /// Restore daylight in Act II.
    TaintedSunEnd,
    /// Update client progress for the current difficulty.
    SetClientStatus { client: usize, status: u32 },
    /// Remove the first carried item with this code. Container items use packet 0x9D.
    RemoveItem { client: usize, code: u32 },
    /// Grant an inventory item and optionally drop it if the inventory is full.
    RewardItem { client: usize, code: u32, level: i32, quality: u8, must_drop: bool },
    /// Change a monster or object's animation mode.
    SetMode { unit: UnitRef, mode: u8 },
    /// Schedule a unit event after the given frame delay.
    SetEvent { unit: UnitRef, event: u8, delay: u32 },
    /// Make the operated chest or quest object untargetable.
    Untargetable { unit: UnitRef },
    /// Roll loot for the operated object.
    ChestDrop { object: UnitRef, client: usize },
    /// Hire the NPC's free quest mercenary.
    HireMerc { client: usize, npc: i32 },
    /// A world creation [`Seeds::spawn`] did not perform.
    Spawn(Spawn),
    /// Start the death animation directly, without a combat kill callback.
    KillMonster { unit: UnitRef },
    /// Remove a live unit from its room.
    RemoveUnit { unit: UnitRef },
    /// Notify the current room's clients immediately, then free the monster.
    RemoveMonsterNow { guid: u32 },
    /// Leave the dead Ancient in the unit table after detaching it from the arena.
    ResetAncient { guid: u32 },
    /// Remove the first inactive copy by class in the specified act, even during travel.
    RemoveInactive { act: u8, unit_type: u8, class: i32 },
    /// Clear AI state, movement and think timers. Set life to zero, enter the dead state and flag
    /// the unit for update.
    KillMonsterInstantly { unit: UnitRef },
    /// Change the room's portal flag.
    RoomPortalFlag { room: u32, on: bool },
    /// Enable a waypoint for the player.
    EnableWaypoint { client: usize, level: i32 },
    /// Process a level-up after an experience reward.
    LevelUp { client: usize },
    /// Destroy the player's portal pair.
    DestroyPortal { client: usize },
    /// Remove the unit's timers for one event type.
    RemoveUnitTimers { unit: UnitRef, event: u8 },
    /// Control an NPC's scripted interaction.
    NpcScript { npc: UnitRef, script: u8 },
    /// Remove collision from a quest object to unblock movement.
    RemoveCollision { unit: UnitRef },
    /// Direct a monster to use a skill at the given position.
    MonsterSkill { unit: UnitRef, skill: i32, x: i32, y: i32 },
    /// Issue the default skill command at (0, 0) before launching the Compelling Orb.
    LaunchOrb { unit: UnitRef },
    /// Kill every living hostile monster (alignment 0) on the level except `except_class`, applying
    /// the death transition to each.
    KillLevelMonsters { level: i32, except_class: i32 },
    /// Suppress treasure class drops.
    NoTreasureClass { unit: UnitRef },
    /// Send the item-use result to the client in packet 0x58.
    ItemAccepted { client: usize, item: u32 },
    /// Apply the resistance bonus from Prison of Ice.
    BonusResistances { client: usize },
    /// Mark a spawned quest monster as resurrected and initialized.
    InitFlags { unit: UnitRef },
    /// Move the preset's ordered (action, world x, world y) path to the quest NPC.
    TransferMapAi { unit: UnitRef, positions: Vec<(i32, i32, i32)> },
    /// Clear the player's target if it still points at the NPC whose conversation ended.
    ClearAiSub { unit: UnitRef, client: usize },
    /// Try every warp in the stairs' room.
    TakeRoomStairs { client: usize, room: Option<u32> },
    /// Set the player's interaction target or clear it with `None`.
    Interact { client: usize, unit: Option<UnitRef> },
    /// Update the portal flag in the room found near the requested position.
    RoomPortalFlagAt { near: Option<u32>, x: i32, y: i32, on: bool },
    /// Award 1.4, 20 or 40 million experience for the Ancients by difficulty. Cap the grant at the
    /// difference between the current and next level thresholds for the class. Apply level-ups
    /// until the class maximum. The quest already sent the 0x28 record.
    AncientsExperience { client: usize, amount: u32 },
    /// Set the target X coordinate of a quest missile.
    MissileTargetX { unit: UnitRef, value: u32 },
    /// Place the Countess's death actor and launch its chest effects together.
    CountessDeathEffect { victim: super::Target },
    /// Search for Tyrael's spawn using the death effect's room and position at arrival.
    SpawnTyrael { at: super::Target },
    /// Drop the requested amount of gold at the unit.
    DropGold { at: UnitRef, amount: i32 },
    /// Initialize a level with an explicit nonzero warp tile.
    InitLevelTile { client: usize, level: i32, tile: i32 },
}

impl Request {
    /// The client index the request names, if any.
    pub fn client(&self) -> Option<usize> {
        match *self {
            Self::SaveBaal { operator, .. } => operator,
            Self::NewSkills { client }
            | Self::AddStat { client, .. }
            | Self::Sound { client, .. }
            | Self::InitLevel { client, .. }
            | Self::Warp { client, .. }
            | Self::ActTransition { client, .. }
            | Self::ClearInteraction { client }
            | Self::TerrorsEndNotice { client, .. }
            | Self::CancelInteraction { client }
            | Self::ClearAiSub { client, .. }
            | Self::SetClientStatus { client, .. }
            | Self::RemoveItem { client, .. }
            | Self::RewardItem { client, .. }
            | Self::ChestDrop { client, .. }
            | Self::HireMerc { client, .. }
            | Self::EnableWaypoint { client, .. }
            | Self::LevelUp { client }
            | Self::DestroyPortal { client }
            | Self::ItemAccepted { client, .. }
            | Self::BonusResistances { client }
            | Self::TakeRoomStairs { client, .. }
            | Self::Interact { client, .. }
            | Self::AncientsExperience { client, .. }
            | Self::InitLevelTile { client, .. } => Some(client),
            Self::SetStat { .. }
            | Self::UnitSound { .. }
            | Self::SaveFile
            | Self::LeaveServer
            | Self::TaintedSunBegin
            | Self::TaintedSunEnd
            | Self::SetMode { .. }
            | Self::SetEvent { .. }
            | Self::Untargetable { .. }
            | Self::Spawn(_)
            | Self::KillMonster { .. }
            | Self::RemoveUnit { .. }
            | Self::RemoveMonsterNow { .. }
            | Self::ResetAncient { .. }
            | Self::RemoveInactive { .. }
            | Self::KillMonsterInstantly { .. }
            | Self::RoomPortalFlag { .. }
            | Self::RemoveUnitTimers { .. }
            | Self::NpcScript { .. }
            | Self::RemoveCollision { .. }
            | Self::MonsterSkill { .. }
            | Self::LaunchOrb { .. }
            | Self::KillLevelMonsters { .. }
            | Self::NoTreasureClass { .. }
            | Self::InitFlags { .. }
            | Self::TransferMapAi { .. }
            | Self::RoomPortalFlagAt { .. }
            | Self::MissileTargetX { .. }
            | Self::CountessDeathEffect { .. }
            | Self::SpawnTyrael { .. }
            | Self::DropGold { .. } => None,
        }
    }
}

/// The animation-mode test of [`Seeds::monsters_near`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeFilter {
    Only(u8),
    Except(u8, u8),
}

/// Return placement applies only during the callback that opens the portal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalReturn {
    Standard,
    Tyrael,
}

/// Synchronous world access for player seeds, unit creation and quest queries.
pub trait Seeds {
    fn player_seed(&mut self, client: usize) -> Option<&mut Seed>;

    /// Attach an owner-only sound before later rewards link to the room.
    /// Hosts without a live player update defer the sound to the request queue.
    fn attach_sound_now(&mut self, _client: usize, _sound: u16) -> bool {
        false
    }

    /// Return the level-up notices in quest order, or defer the award without a live game.
    fn ancients_experience_now(&mut self, _client: usize, _amount: u32) -> Option<Vec<(usize, Vec<u8>)>> {
        None
    }

    /// Return the unit if created immediately. Otherwise return `None` so the caller can queue
    /// [`Request::Spawn`].
    fn spawn(&mut self, _spawn: &Spawn) -> Option<super::Target> {
        None
    }

    /// Attempt the chest roll before later drops reserve cells. A host without
    /// the object can defer the roll through the request queue.
    fn roll_chest_now(&mut self, _object: UnitRef, _client: usize) -> bool {
        false
    }

    /// Return true once placement was attempted, even if the ground was full.
    /// Providers without live loot leave the drop to the host.
    fn drop_gold_now(&mut self, _at: super::Target, _amount: i32) -> bool {
        false
    }

    /// Return the replacement and its searched home, which can differ on a wider placement.
    /// Providers without a collision map treat the requested point as clear.
    fn spawn_replacement_jerhyn(&mut self, room: u32, point: [i32; 2]) -> Option<(super::Target, [i32; 2])> {
        let jerhyn = super::a2q4::try_jerhyn_at(self, room, point)?;
        Some((jerhyn, point))
    }

    fn spawn_portal(&mut self, spawn: &Spawn, _placement: PortalReturn) -> Option<super::Target> {
        self.spawn(spawn)
    }

    /// Whether the NPC is running a scripted interaction.
    fn has_ai_sub(&mut self, _unit: UnitRef) -> bool {
        false
    }

    /// Whether the slain monster has type 0xE or a boss marker.
    fn is_boss(&mut self, _unit: UnitRef) -> bool {
        false
    }

    /// Item level for a boss reward, or no drop for an ordinary monster.
    fn boss_drop_level(&mut self, unit: UnitRef) -> Option<i32> {
        self.is_boss(unit).then_some(1)
    }

    /// Scan rooms adjacent to `rooms_of` in room unit order for prisoners or barricades. Match
    /// class and mode, and require collision distance to `near` below `max_distance`.
    fn monsters_near(&mut self, _rooms_of: UnitRef, _class: i32, _near: UnitRef, _max_distance: i32, _modes: ModeFilter) -> Vec<super::Target> {
        Vec::new()
    }

    /// Check the player's waypoint for this difficulty. Default to true to suppress Anya's portal
    /// before quest introduction.
    fn has_waypoint(&mut self, _client: usize, _level: i32) -> bool {
        true
    }

    /// Level containing the player's portal, or `None` without one.
    fn portal_level(&mut self, _client: usize) -> Option<i32> {
        None
    }

    /// The player is neither in `Death` nor `Dead` mode.
    fn player_alive(&mut self, _client: usize) -> bool {
        true
    }

    /// Check for a player in the object's room strictly closer than `max_distance` for the Mephisto
    /// bridge.
    fn player_near(&mut self, _object: UnitRef, _max_distance: i32) -> bool {
        false
    }

    /// A player body is still linked in this room or an allocated neighbor.
    fn player_body_near_room(&mut self, _room: u32) -> bool {
        false
    }

    /// Remove the item and notify its owner during the current callback.
    fn remove_quest_item_now(&mut self, _client: usize, _code: u32) {}

    /// Create a normal quest item at player level and return its GUID, even on a required drop.
    fn reward_quest_item_guid(&mut self, _client: usize, _code: u32) -> Option<u32> {
        None
    }

    /// Create a reward during the callback when quest progress depends on the result.
    /// Return the created item's code, including for a required ground drop.
    fn reward_item_now(&mut self, _client: usize, _code: u32, _level: i32, _quality: u8, _must_drop: bool) -> Option<u32> {
        None
    }

    /// Drop sound for an item code, defaulting to zero.
    fn drop_sound(&mut self, _code: u32) -> u16 {
        0
    }

    /// Resolve a subtile from a live room and its neighbors.
    fn nearby_room(&mut self, _from: u32, _x: i32, _y: i32) -> Option<u32> {
        None
    }

    /// Find a room by subtile coordinates in the zero-based act. Return `None` while the act or
    /// room is unloaded.
    fn room_at(&mut self, _act: u8, _x: i32, _y: i32) -> Option<u32> {
        None
    }

    /// Check the position for collision using the given mask.
    fn collides(&mut self, _unit: UnitRef, _x: i32, _y: i32, _mask: u32) -> bool {
        false
    }
}




/// Seeds held by client index (unit tests and hosts without a live area).
impl Seeds for Vec<Seed> {
    fn player_seed(&mut self, client: usize) -> Option<&mut Seed> {
        self.get_mut(client)
    }
}
