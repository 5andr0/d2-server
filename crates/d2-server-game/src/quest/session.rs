//! Each game owns one [`Quests`] initialized from a game seed draw. Load each player's quest record
//! for the current difficulty and queue quest packets before the other join data (0x0B, 0x5F, stats
//! and vitals).
//!
//! The first join selects the quest set, handles reconnects, runs start handlers (0xD) at
//! experience frame zero and checks the Den, Radament, Golden Bird, Fallen Angel and Siege
//! sequences. Later joins run event 0xE. Send introduction flags (0x5E), the player's record (0x28
//! type 6) and game flags (0x29), followed by 0x89 {0} if the introduced Den reached state 4.
//!
//! Disconnect runs after party removal, pet release and client removal, before trade cancellation.
//! Dispatch event 9 for each carried quest item in inventory order, then event 10 to all quests
//! before removing the player.

use super::{QuestItem, Quests, Record, Request, Seeds};
use crate::seed::Seed;

/// Player data available when the session joins the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoiningPlayer {
    /// The session's client index (the packet recipient).
    pub client: usize,
    pub guid: u32,
    pub class: u8,
    pub party: u16,
    /// The saved quest record of the game's difficulty (48 words).
    pub record: Record,
    /// Saved spoken-to bits for this difficulty as a little-endian u64.
    pub spoken: u64,
    /// Second introduction bank for this difficulty, with the same layout.
    pub intro2: u64,
}

/// What the join produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinOutcome {
    /// The player's index in [`Quests::players`] (for later hooks and the save).
    pub player: usize,
    /// Queue these client and packet pairs in order before the remaining game data.
    pub packets: Vec<(usize, Vec<u8>)>,
    /// Requests the join made of the rest of the server.
    pub requests: Vec<Request>,
}

/// Join handlers read this player's seed and waypoints before the player enters the world.
struct JoinSeed<'a> {
    client: usize,
    seed: &'a mut Seed,
    has_waypoint: &'a dyn Fn(i32) -> bool,
}

impl Seeds for JoinSeed<'_> {
    fn player_seed(&mut self, client: usize) -> Option<&mut Seed> {
        (client == self.client).then_some(&mut *self.seed)
    }

    fn has_waypoint(&mut self, client: usize, level: i32) -> bool {
        client != self.client || (self.has_waypoint)(level)
    }
}

/// Run quest join handlers for a loaded player.
pub fn player_join_game(quests: &mut Quests, joining: JoiningPlayer, experience_frame: i32, seed: &mut Seed) -> JoinOutcome {
    join_with_frames(quests, joining, Vec::new(), &[experience_frame], seed, &|_| true)
}

/// Restore the loaded inventory for both start and join handlers. The first player also
/// supplies saved waypoints when restoring previously completed quests.
pub(crate) fn player_join_game_with_waypoints(
    quests: &mut Quests,
    joining: JoiningPlayer,
    items: Vec<QuestItem>,
    seed: &mut Seed,
    has_waypoint: impl Fn(i32) -> bool,
) -> JoinOutcome {
    join_with_frames(quests, joining, items, &[0], seed, &has_waypoint)
}

/// A new character joins twice on the same unit, at experience frame 1 during creation and frame 0
/// during loading. Both joins send quest state.
pub fn created_player_join_game(quests: &mut Quests, joining: JoiningPlayer, seed: &mut Seed) -> JoinOutcome {
    join_with_frames(quests, joining, Vec::new(), &[1, 0], seed, &|_| true)
}

fn join_with_frames(
    quests: &mut Quests,
    joining: JoiningPlayer,
    items: Vec<QuestItem>,
    experience_frames: &[i32],
    seed: &mut Seed,
    has_waypoint: &dyn Fn(i32) -> bool,
) -> JoinOutcome {
    let pending = quests.drain();
    let pending_requests = std::mem::take(&mut quests.requests);
    let JoiningPlayer { client, guid, class, party, record, spoken, intro2 } = joining;
    let player = quests.add_player(client, guid, class, party, record);
    // Restored items are already owned when the handlers run. Loading is not a pickup.
    quests.players[player].items = items;
    quests.players[player].spoken = spoken;
    quests.players[player].intro2 = intro2;
    let mut seeds = JoinSeed { client, seed, has_waypoint };
    for &experience_frame in experience_frames {
        quests.on_player_join(player, experience_frame, &mut seeds);
    }
    let packets = quests.drain();
    let requests = std::mem::replace(&mut quests.requests, pending_requests);
    quests.out = pending;
    JoinOutcome { player, packets, requests }
}

impl Quests {
    /// Go back to the progress `before` a join, keeping what the world registered since.
    pub(crate) fn take_back_join(&mut self, before: Self) {
        let world = std::mem::replace(self, before);
        self.attached = world.attached;
        self.units = world.units;
        self.regions = world.regions;
        self.room_levels = world.room_levels;
        self.adjacent_rooms = world.adjacent_rooms;
        self.acts_loaded = world.acts_loaded;
        self.staff_tomb_level = world.staff_tomb_level;
    }
}

/// Current quest record to save.
pub fn player_record(quests: &Quests, player: usize) -> Option<&Record> {
    quests.players.get(player).map(|player| &player.record)
}

/// Player data available at disconnect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeavingPlayer {
    /// The index [`player_join_game`] returned.
    pub player: usize,
    /// Carried items in inventory order with their quest numbers. Ordinary items may be omitted.
    pub items: Vec<QuestItem>,
}

/// What the leave produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaveOutcome {
    /// `(client, packet)` in send order for the players that stay.
    pub packets: Vec<(usize, Vec<u8>)>,
    /// Requests the leave handlers made of the rest of the server.
    pub requests: Vec<Request>,
    /// The leaving player's quest record after the disconnect handlers.
    pub record: Record,
}

/// Run disconnect handlers and remove the player from client and GUID lookups. Return `None` for
/// unknown or previously removed indices.
pub fn player_leave_game(quests: &mut Quests, leaving: LeavingPlayer, seeds: &mut dyn Seeds) -> Option<LeaveOutcome> {
    player_leave_game_with_lookup(quests, leaving, None, seeds)
}

/// Live inventories can contain quest items that are ineligible for a lookup by code.
pub(crate) fn player_leave_game_with_lookup(
    quests: &mut Quests,
    leaving: LeavingPlayer,
    lookup: Option<Vec<QuestItem>>,
    seeds: &mut dyn Seeds,
) -> Option<LeaveOutcome> {
    let player = leaving.player;
    if quests.players.get(player).is_none_or(|p| p.left) {
        return None;
    }
    let pending = quests.drain();
    let pending_requests = std::mem::take(&mut quests.requests);
    // The player has already left the party.
    quests.players[player].party = u16::MAX;
    quests.players[player].items = leaving.items;
    quests.disconnect_with_lookup(player, lookup, seeds);
    let client = quests.players[player].client;
    quests.players[player].left = true;
    quests.sessions.retain(|&(_, with)| with != client);
    let packets = quests.drain().into_iter().filter(|&(to, _)| to != client).collect();
    let requests = std::mem::replace(&mut quests.requests, pending_requests);
    quests.out = pending;
    Some(LeaveOutcome { packets, requests, record: quests.players[player].record })
}

/// Drain pending world requests in issue order.
pub fn take_requests(quests: &mut Quests) -> Vec<Request> {
    std::mem::take(&mut quests.requests)
}
