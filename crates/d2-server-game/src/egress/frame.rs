//! Packet-producing phases of a game frame. Player timers run before client updates. Linked
//! units retain their messages until every client has had a chance to read them.
//!
//! The host supplies room changes, non-player updates and optional player packet parts.
//! Environment updates, world maintenance, timeouts and periodic saves run outside this module.
//! Quest timers live in `quests`.

use super::{
    Halt,
    overhead::Hover,
    queue::PacketQueue,
    vitals::{self, PlayerBasics, PlayerVitals, StagedHealth},
    writers::{self, EventMessage, PlayerJoin},
};

/// Connection states handled during client updates.
pub const STATE_JOINING: u32 = 3;
pub const STATE_IN_GAME: u32 = 4;
pub const STATE_CHANGING_ACT: u32 = 5;

/// Frame intervals for periodic work.
pub const QUEST_TIMER_FRAMES: u32 = 0x14;
pub const IDLE_ROOM_FRAMES: u32 = 0xC;
pub const FREE_DUNGEON_FRAMES: u32 = 0xB;
pub const SAVE_ALL_FRAMES: u32 = 0x2000;

/// Player unit type on the wire.
pub const UNIT_PLAYER: u8 = 0;
/// Party ID sent in 0x8D for a player without a party.
pub const NO_PARTY: u16 = 0xFFFF;

/// Relationship flags used to filter outgoing messages.
pub mod relation {
    /// Block hover text in the owner's entry for the viewer.
    pub const HOVER_BLOCK_OWNER: u32 = 2;
    /// Block hover text in the viewer's entry for the owner.
    pub const HOVER_BLOCK_VIEWER: u32 = 4;
    /// Allow the recipient to attack the other player.
    pub const HOSTILE: u32 = 8;
}

/// Player timers that affect outgoing packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerTimer {
    /// Event 3 regenerates player stats.
    Regen,
    /// Event 6 expires hover text.
    Hover,
    /// Event 0xC removes expired stat lists.
    StatListExpiry,
}

/// Due frame, owning client and event type of an armed timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timer {
    pub frame: u32,
    pub client: usize,
    pub kind: PlayerTimer,
}

/// One player's relationship with another player.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerListEntry {
    pub guid: u32,
    /// Party status is 0 for none, 1 for membership, 2 for an invitation received from the
    /// other player and 4 for one sent to them.
    pub is_partied: u16,
    pub relationship_flags: u32,
    pub hostile_delay: u32,
}

/// The player unit and client fields the egress producers read.
#[derive(Clone, Default)]
pub struct Client {
    pub client_no: i32,
    /// Logon sequence in the host. Zero keeps insertion order for standalone games.
    pub registration: u64,
    pub connection_state: u32,
    /// Counts client updates since the last vitals evaluation.
    pub room_ticker: i32,
    pub queue: PacketQueue,
    pub basics: PlayerBasics,
    /// `None`: no control unit.
    pub unit: Option<PlayerVitals>,
    pub guid: u32,
    pub class: u8,
    pub char_name: Vec<u8>,
    pub account: Vec<u8>,
    pub level: u16,
    pub party_id: u16,
    pub guild_flags: u16,
    pub guild_tag: Vec<u8>,
    pub guild_name: Vec<u8>,
    /// Pet list packets (0x7A and 0x81) for this player.
    pub pet_list: Vec<Vec<u8>>,
    /// Arena score sent as an unsigned 16-bit value.
    pub score: i32,
    /// The arena score has changed since the last update.
    pub score_dirty: bool,
    /// Arena death marker from client flag bit 2.
    pub dead: bool,
    /// Corpse GUIDs in inventory chain order.
    pub corpses: Vec<u32>,
    /// Relationships in list order, head first.
    pub player_list: Vec<PlayerListEntry>,
    /// Stat and value pairs to report on the next update.
    pub changed_stats: Vec<(u16, u32)>,
    /// Extended flag bit 21 requests an inventory refresh on the next client update. Cleanup
    /// clears it only for linked units.
    pub refresh_inventory: bool,
    /// Completing an act change refreshes equipment after the owner's room pass.
    /// Later observers still read that refresh on the player's current link.
    pub act_inventory_refreshed: bool,
    /// Whether all rooms near the client are active.
    pub near_rooms_active: bool,
    /// Health updates (0xAB) queued during regeneration.
    pub staged_health: Vec<StagedHealth>,
    /// A life and hit class update suppresses queued 0xAB packets.
    pub upgrade_life_and_hit_class: bool,
    /// Current hover text, if any.
    pub hover: Option<Hover>,
    /// Send or clear hover text on the next unit update.
    pub has_text_message: bool,
    /// Whether the character has the hardcore save flag (4).
    pub hardcore: bool,
    /// Millisecond tick when the hostile delay was last set.
    pub hostile_delay_tick: u32,
    /// Client room, normally shared with the unit. An unplaced unit cannot join an update list.
    pub room: Option<u32>,
    /// Adjacent rooms in list order, including the client's own room.
    pub adjacent_rooms: Vec<u32>,
    /// A relocation can link the unit into its new room before the client changes rooms. Store
    /// the new room here during that gap. `None` means the unit is in `room`.
    pub unit_room: Option<u32>,
    /// Already linked into the room's update list this frame.
    pub linked: bool,
    /// Send initialization to other clients before this unit's first update. Set on creation
    /// and cleared when the linked unit is processed.
    pub new_unit: bool,
    /// Quest record words for the current difficulty.
    pub quest_record: Vec<u16>,
    /// Scroll of Resistance bonus earned in the other two difficulties.
    pub other_scroll_bonus: u8,
    /// Act of the unit's level, or `None` without a room.
    pub level_act: Option<u8>,
    /// Act whose send marker gates adjacent-room updates. Defaults to [`Client::level_act`]
    /// when the host does not track the client's act separately.
    pub act: Option<u8>,
    /// Mode message staged by the application until linked-unit cleanup.
    pub mode_message: Option<ModeMessage>,
    /// Target room and fallback for a move. Only recipients near the target get 0x10. Others
    /// get 0x0F with the path's SP1. Cleared with `mode_message`.
    pub mode_near_target: Option<(u32, Vec<u8>)>,
    /// Send the 0x15 reassignment to all recipients, including the owner, before the mode
    /// message.
    pub teleported: Option<Vec<u8>>,
    /// Successful position sync corrects observers only. A full teleport takes precedence.
    pub sync_reassign: Option<Vec<u8>>,
    /// Send 0x2C after queued packets. An explicit recipient restricts the sound to that
    /// client.
    pub event_sound: Option<(Vec<u8>, Option<usize>)>,
}

/// Player mode messages for one frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModeMessage {
    /// Packet for the owner. Movement and stop messages sent only to other clients leave this
    /// empty.
    pub owner: Option<Vec<u8>>,
    /// To every other recipient.
    pub others: Option<Vec<u8>>,
}

impl Client {
    /// During a reveal only rooms already added to this client's list can supply a target.
    pub(crate) fn observer_mode<'a>(&self, packet: Option<&'a [u8]>, near_target: Option<&'a (u32, Vec<u8>)>) -> Option<&'a [u8]> {
        match near_target {
            Some((room, fallback)) if !self.adjacent_rooms.contains(room) => Some(fallback),
            _ => packet,
        }
    }

    /// The unit can reach its destination before the client's visible rooms change.
    pub(crate) fn current_unit_room(&self) -> Option<u32> {
        self.unit_room.or(self.room)
    }

    pub fn queue_packet(&mut self, bytes: &[u8]) {
        self.queue.queue(bytes);
    }

    fn join_record(&self) -> PlayerJoin<'_> {
        PlayerJoin {
            guid: self.guid,
            class: self.class,
            name: &self.char_name,
            level: self.level,
            party_id: self.party_id,
            guild_flags: self.guild_flags,
            guild_tag: &self.guild_tag,
            guild_name: &self.guild_name,
        }
    }

    /// Find the first relationship entry for this GUID.
    pub fn list_entry(&self, guid: u32) -> Option<&PlayerListEntry> {
        self.player_list.iter().find(|entry| entry.guid == guid)
    }

    pub fn list_entry_mut(&mut self, guid: u32) -> Option<&mut PlayerListEntry> {
        self.player_list.iter_mut().find(|entry| entry.guid == guid)
    }
}

/// Frame state and clients of one game.
#[derive(Clone, Default)]
pub struct Game {
    pub frame: u32,
    pub clients: Vec<Client>,
    /// Player timers in arming order. Dispatch selects those due on the current frame.
    pub timers: Vec<Timer>,
    /// Player units in link order. Room traversal starts at the head, so newer links come
    /// first.
    pub update_list: Vec<usize>,
    /// Object packets interleaved with `update_list` by link order.
    pub object_updates: Vec<ObjectUpdate>,
    /// At least one arena score needs an update.
    pub scores_dirty: bool,
    /// Arena scoring rules for this game.
    pub arena: ArenaTxt,
    /// Quest clock and data used by quest timers.
    pub quests: super::quests::QuestControl,
    /// The application appends players at placement and keeps their indices stable.
    pub appended_clients: bool,
    /// The application uses its own roster to send join, party and 0x5A event packets during
    /// the transition from state 3 to 4.
    pub application_membership: bool,
    /// Per-act send markers. Linking a unit sets its act's marker until update lists are
    /// cleared.
    pub act_linked: [bool; 5],
    /// The application dispatches adjacent-room updates via [`room_links`] and
    /// [`dispatch_room_link`]. Skip the built-in pass to avoid duplicate packets.
    pub application_room_updates: bool,
    /// Per-client [`PlayerParts`] for the owner's update when a warp takes the unit outside the
    /// previous adjacency. This update runs separately from the room pass.
    pub own_player_parts: std::collections::BTreeMap<usize, PlayerParts>,
}

/// Object packets shared by all clients whose adjacent rooms include `room`. New objects send
/// initialization before their mode update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectUpdate {
    pub room: u32,
    /// Only world objects have an object GUID. Warps and gold use independent ID spaces.
    pub object_guid: Option<u32>,
    /// `update_list.len()` when the object was linked: it is newer than that many players.
    pub after: usize,
    pub packets: Vec<Vec<u8>>,
}

/// Link packets without an object GUID, such as a warp or gold pile.
pub fn link_object(game: &mut Game, room: u32, packets: Vec<Vec<u8>>) {
    link_room_update(game, room, None, packets);
}

/// Retain the object's identity so it can be unlinked before the room update is sent.
pub(crate) fn link_room_update(game: &mut Game, room: u32, object_guid: Option<u32>, packets: Vec<Vec<u8>>) {
    let after = game.update_list.len();
    game.object_updates.push(ObjectUpdate { room, object_guid, after, packets });
    let act = room_act(game, room);
    mark_act(game, act);
}

/// Keep link indices stable for the population marks that interleave objects and monsters.
pub(crate) fn unlink_object(game: &mut Game, guid: u32) {
    for update in &mut game.object_updates {
        if update.object_guid == Some(guid) {
            update.packets.clear();
        }
    }
}

/// Score adjustments for arena kills and deaths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArenaTxt {
    pub suicide: i32,
    pub player_kill: i32,
    pub player_kill_percent: i32,
    pub monster_kill: i32,
    pub player_death: i32,
    pub player_death_percent: i32,
    pub monster_death: i32,
}

impl ArenaTxt {
    /// One 28-byte record of `arena.bin` with seven little-endian 32-bit integers.
    pub const RECORD_BYTES: usize = 28;

    /// Read record `index` from `arena.bin` after the 32-bit record count.
    pub fn from_bin(bytes: &[u8], index: usize) -> Option<Self> {
        let (count, records) = bytes.split_first_chunk::<4>()?;
        let count = usize::try_from(i32::from_le_bytes(*count)).ok()?;
        if records.len() != count.checked_mul(Self::RECORD_BYTES)? || index >= count {
            return None;
        }
        let record = &records[index * Self::RECORD_BYTES..][..Self::RECORD_BYTES];
        let field = |n: usize| i32::from_le_bytes(record[n * 4..n * 4 + 4].try_into().unwrap());
        Some(Self {
            suicide: field(0),
            player_kill: field(1),
            player_kill_percent: field(2),
            monster_kill: field(3),
            player_death: field(4),
            player_death_percent: field(5),
            monster_death: field(6),
        })
    }
}

/// A player or monster involved in an arena kill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combatant {
    Player(usize),
    Monster,
}

/// Item requirements update (0x48), 11 bytes with zero padding.
pub fn item_requirements_met(unit_type: u8, guid: u32, action: u8) -> Vec<u8> {
    let mut out = vec![0x48, unit_type, action];
    out.extend_from_slice(&guid.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out
}

/// Send 0x48 after inventory refresh. The caller handles recalculation of enabled items.
fn refresh_inventory(client: &mut Client) {
    let packet = item_requirements_met(0, client.guid, 0);
    client.queue_packet(&packet);
}

/// Append a player timer. Move deadlines at or before the current frame to the next frame.
pub fn set_event(game: &mut Game, client: usize, kind: PlayerTimer, frame: u32) {
    let frame = if frame <= game.frame {
        game.frame + 1
    } else {
        frame
    };
    game.timers.push(Timer {
        frame,
        client,
        kind,
    });
}

/// On placement, schedule regeneration (event 3) for the next frame. The ally and party update
/// (event 0xB at frame + 0xFA) is omitted here.
pub fn place_player(game: &mut Game, client: usize, room: u32, adjacent_rooms: Vec<u32>) {
    game.clients[client].room = Some(room);
    game.clients[client].adjacent_rooms = adjacent_rooms;
    let frame = game.frame + 1;
    set_event(game, client, PlayerTimer::Regen, frame);
}

/// Link a placed unit at most once per frame. Skip units without a room.
pub fn link_unit(game: &mut Game, client: usize) {
    let unit = &mut game.clients[client];
    if unit.room.is_none() || unit.linked {
        return;
    }
    unit.linked = true;
    let act = unit.level_act;
    game.update_list.push(client);
    mark_act(game, act);
}

/// Set the send marker for a linked unit's act if known.
pub fn mark_act(game: &mut Game, act: Option<u8>) {
    if let Some(act) = act
        && let Some(marker) = game.act_linked.get_mut(act as usize)
    {
        *marker = true;
    }
}

/// The act of `room` as the clients holding it know it: adjacent rooms share their act, so
/// the `level_act` of any client whose near list holds the room.
pub fn room_act(game: &Game, room: u32) -> Option<u8> {
    game.clients
        .iter()
        .filter(|client| client.room == Some(room) || client.adjacent_rooms.contains(&room))
        .find_map(|client| client.level_act)
}

/// Skip the room walk when the client's act has no send marker. Clients with an unknown act
/// bypass this check.
pub fn act_send_marker(game: &Game, recipient: usize) -> bool {
    let client = &game.clients[recipient];
    match client.act.or(client.level_act) {
        Some(act) => game.act_linked.get(act as usize).copied().unwrap_or(false),
        None => true,
    }
}

/// Run this frame's player timers in arming order. Timers scheduled by callbacks wait for a
/// later frame.
pub fn dispatch_player_timers(game: &mut Game) {
    dispatch_player_timers_with_recovery(game, |_, unit| vitals::recover_stamina_and_mana(unit));
}

/// The live area can interleave stamina and mana recovery with player animation events.
pub(crate) fn dispatch_player_timers_with_recovery(game: &mut Game, mut recover: impl FnMut(usize, &mut PlayerVitals)) {
    let frame = game.frame;
    let due: Vec<Timer> = game
        .timers
        .iter()
        .copied()
        .filter(|timer| timer.frame == frame)
        .collect();
    game.timers.retain(|timer| timer.frame != frame);
    for timer in due {
        match timer.kind {
            PlayerTimer::Regen => periodic_stat_regen_event(game, timer.client, |unit| recover(timer.client, unit)),
            PlayerTimer::Hover => super::overhead::hover_text_event(game, timer.client),
            PlayerTimer::StatListExpiry => stat_list_expiry_event(game, timer.client),
        }
    }
}

/// Event 3 schedules the next frame before checking for death. If regeneration queues a 0xAB
/// update, link the unit.
fn periodic_stat_regen_event(game: &mut Game, client: usize, recover: impl FnOnce(&mut PlayerVitals)) {
    let frame = game.frame + 1;
    set_event(game, client, PlayerTimer::Regen, frame);
    let Some(unit) = game.clients[client].unit.as_mut() else {
        return;
    };
    let gfx = unit.state_gfx;
    let staged = vitals::periodic_stat_regen_with(unit, recover);
    // Clearing a removed potion's state links the unit.
    let state_changed = unit.state_gfx != gfx;
    if let Some(staged) = staged {
        game.clients[client].staged_health.push(staged);
        link_unit(game, client);
    }
    if state_changed {
        link_unit(game, client);
    }
}

/// Event 0xC removes stat lists due this frame. A resulting state change links the unit.
fn stat_list_expiry_event(game: &mut Game, client: usize) {
    let frame = game.frame as i32;
    let Some(unit) = game.clients[client].unit.as_mut() else {
        return;
    };
    let gfx = unit.state_gfx;
    vitals::remove_expired_stat_lists(unit, frame);
    if unit.state_gfx != gfx {
        link_unit(game, client);
    }
}

/// A player can attack another player only if the recipient marks that player hostile.
/// Self-targeting always fails.
pub fn can_attack(game: &Game, recipient: usize, unit: usize) -> bool {
    recipient != unit
        && game.clients[recipient]
            .list_entry(game.clients[unit].guid)
            .is_some_and(|entry| entry.relationship_flags & relation::HOSTILE != 0)
}

/// Send the staged mode message, queued health packets and any hover text update in order. A
/// recipient needs a controlled unit that can attack the sender to receive 0xAB. A pending life
/// and hit class update suppresses 0xAB.
pub fn packet_update_for_client(game: &mut Game, unit: usize, recipient: usize) {
    let parts = if unit == recipient { game.own_player_parts.remove(&unit) } else { None };
    packet_update_for_client_with(game, unit, recipient, &parts.unwrap_or_default());
}

/// Parts of a player update supplied by the application's own unit model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerParts {
    /// Item updates (extended flag bit 0), followed by 0x47 and 0x48.
    pub items: Vec<Vec<u8>>,
    /// Mode packets staged by the application.
    pub mode: Vec<Vec<u8>>,
    /// Unit messages filtered for this recipient, sent after any staged 0xAB.
    pub queue: Vec<Vec<u8>>,
    /// Sound packet requested by update flag bit 10.
    pub sound: Vec<Vec<u8>>,
    /// Life and hit class packets (0x0D/0x13). The corresponding flag also suppresses 0xAB.
    pub life: Option<Vec<u8>>,
    /// Complete state delta, including any potion changes.
    pub states: Vec<Vec<u8>>,
    /// Overlay packets for this player.
    pub overlay: Vec<Vec<u8>>,
    /// Unchanged velocity percentage, attack rate, level, strength and dexterity.
    pub attributes: Vec<Vec<u8>>,
}

/// Merge application packets into [`packet_update_for_client`] in send order. Send 0x15, items,
/// mode, queued messages (0xAB first), sound, hover text, 0x0D/0x13, state, overlay and
/// attributes.
pub fn packet_update_for_client_with(game: &mut Game, unit: usize, recipient: usize, parts: &PlayerParts) {
    let mut packets = Vec::new();
    let owner = &game.clients[unit];
    if let Some(packet) = &owner.teleported {
        packets.push(packet.clone());
    } else if unit != recipient {
        packets.extend(owner.sync_reassign.iter().cloned());
    }
    packets.extend(parts.items.iter().cloned());
    // A new assignment includes equipment, and an application item update
    // already ends with the modifier and requirements pair.
    if owner.act_inventory_refreshed && unit != recipient && !owner.new_unit && parts.items.is_empty() {
        use d2_gs::d2gs_messages::{ServerMessage, s2c};
        packets.push(ServerMessage::Relator1(s2c::Relator1 {
            unit_type: UNIT_PLAYER, unit_id: owner.guid, ..Default::default()
        }).encode());
        packets.push(ServerMessage::Relator2(s2c::Relator2 {
            unit_type: UNIT_PLAYER, unit_id: owner.guid, ..Default::default()
        }).encode());
    }
    if let Some(message) = owner.mode_message.as_ref() {
        let packet = if unit == recipient {
            message.owner.as_deref()
        } else {
            game.clients[recipient].observer_mode(message.others.as_deref(), owner.mode_near_target.as_ref())
        };
        packets.extend(packet.map(<[u8]>::to_vec));
    }
    packets.extend(parts.mode.iter().cloned());
    if !owner.upgrade_life_and_hit_class
        && parts.life.is_none()
        && game.clients[recipient].unit.is_some()
        && can_attack(game, recipient, unit)
    {
        for staged in &owner.staged_health {
            packets.push(writers::health_update(UNIT_PLAYER, owner.guid, staged.hp_pct128));
        }
    }
    packets.extend(parts.queue.iter().cloned());
    if let Some((sound, only)) = owner.event_sound.as_ref()
        && only.is_none_or(|only| only == recipient)
    {
        packets.push(sound.clone());
    }
    packets.extend(parts.sound.iter().cloned());
    if owner.has_text_message
        && let Some(packet) = super::overhead::hover_text_for(game, unit, recipient)
    {
        packets.push(packet);
    }
    packets.extend(parts.life.iter().cloned());
    // Hosts without an area state delta still send potion changes from vitals.
    if parts.states.is_empty()
        && let Some(vitals) = owner.unit.as_ref()
        && vitals.state_gfx != 0
    {
        packets.extend(vitals::state_delta_packets(UNIT_PLAYER, owner.guid, vitals));
    }
    packets.extend(parts.states.iter().cloned());
    packets.extend(parts.overlay.iter().cloned());
    packets.extend(parts.attributes.iter().cloned());
    for packet in packets {
        game.clients[recipient].queue_packet(&packet);
    }
}

/// One unit linked into a room's update list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomLink {
    /// The player of client `client`, at `position` in [`Game::update_list`].
    Player { client: usize, position: usize },
    /// Entry `order` of [`Game::object_updates`].
    Object { order: usize },
}

impl RoomLink {
    /// Linked before the link mark `(players, objects)` ([`link_mark`]) was taken.
    pub fn before(self, mark: (usize, usize)) -> bool {
        match self {
            RoomLink::Player { position, .. } => position < mark.0,
            RoomLink::Object { order } => order < mark.1,
        }
    }
}

/// The current link counts `(players, objects)`: links made later are newer.
pub fn link_mark(game: &Game) -> (usize, usize) {
    (game.update_list.len(), game.object_updates.len())
}

/// Walk the room's update list newest first because links are inserted at the head.
pub fn room_links(game: &Game, room: u32) -> Vec<RoomLink> {
    // Link order keys: player `i` is 2i+1, an object linked after `after` players is
    // 2*after (objects of one key in their own link order).
    let mut units: Vec<(usize, usize, RoomLink)> = game
        .update_list
        .iter()
        .enumerate()
        .filter(|&(_, &unit)| game.clients[unit].current_unit_room() == Some(room))
        .map(|(position, &client)| (2 * position + 1, 0, RoomLink::Player { client, position }))
        .collect();
    units.extend(
        game.object_updates
            .iter()
            .enumerate()
            .filter(|(_, update)| update.room == room)
            .map(|(order, update)| (2 * update.after, order, RoomLink::Object { order })),
    );
    units.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    units.into_iter().map(|(_, _, link)| link).collect()
}

/// Dispatch one linked unit's packets. For players, include the application's `parts`.
pub fn dispatch_room_link(game: &mut Game, recipient: usize, link: RoomLink, parts: &PlayerParts) {
    match link {
        RoomLink::Player { client, .. } => packet_update_for_client_with(game, client, recipient, parts),
        RoomLink::Object { order } => {
            let packets = game.object_updates[order].packets.clone();
            for packet in packets {
                game.clients[recipient].queue_packet(&packet);
            }
        }
    }
}

/// Check the act send marker, then visit adjacent rooms in list order. Within each room
/// dispatch the newest links first.
fn send_adjacent_room_updates(game: &mut Game, recipient: usize) {
    if !act_send_marker(game, recipient) {
        return;
    }
    let rooms = game.clients[recipient].adjacent_rooms.clone();
    for room in rooms {
        for link in room_links(game, room) {
            dispatch_room_link(game, recipient, link, &PlayerParts::default());
        }
    }
}

/// Send adjacent-room updates, changed stats to the owner and any inventory refresh requested
/// by bit 21. Advance the room ticker, update arena scores and link the unit to its room.
pub fn update_single_client(game: &mut Game, index: usize) -> Result<(), Halt> {
    update_single_client_with(game, index, &mut |_, _| Ok(()))
}

/// Run [`update_single_client`] with application-owned rooms. After the room ticker advances,
/// `room_change` handles area entry, NPC introductions and changes between the client's room
/// and the unit's room.
pub fn update_single_client_with(
    game: &mut Game,
    index: usize,
    room_change: &mut dyn FnMut(&mut Game, usize) -> Result<(), Halt>,
) -> Result<(), Halt> {
    if game.clients[index].unit.is_none() {
        return Ok(());
    }
    if game.clients[index].room.is_some() && !game.application_room_updates {
        send_adjacent_room_updates(game, index);
    }
    let client = &mut game.clients[index];
    let mut changed = std::mem::take(&mut client.changed_stats);
    // Several requests can change the same stat before this pass. Put the newest value
    // first among equal IDs so the owner receives each final value once in stat order.
    changed.reverse();
    changed.sort_by_key(|&(stat, _)| stat);
    changed.dedup_by_key(|entry| entry.0);
    for (stat, value) in changed {
        let packet = writers::set_attribute(stat, value)?;
        client.queue_packet(&packet);
    }
    if client.refresh_inventory {
        refresh_inventory(client);
    }
    client.room_ticker += 1;
    room_change(game, index)?;
    update_player_kill_state(game, index);
    link_unit(game, index);
    Ok(())
}

/// For each linked unit, release queued messages and clear extended bits 11, 12, 16 and 21
/// (mask 0x211800), life and hit class updates, text and dirty scores. Then clear the lists and
/// the game-wide arena flag.
pub fn process_unit_update_flags(game: &mut Game) {
    game.object_updates.clear();
    for unit in std::mem::take(&mut game.update_list) {
        let client = &mut game.clients[unit];
        client.staged_health.clear();
        client.upgrade_life_and_hit_class = false;
        client.refresh_inventory = false;
        client.act_inventory_refreshed = false;
        client.has_text_message = false;
        client.score_dirty = false;
        client.linked = false;
        client.new_unit = false;
        client.mode_message = None;
        client.mode_near_target = None;
        client.teleported = None;
        client.sync_reassign = None;
        client.event_sound = None;
        // Clear pending state graphics updates.
        if let Some(vitals) = client.unit.as_mut() {
            vitals.state_gfx = 0;
        }
    }
    game.scores_dirty = false;
    game.act_linked = [false; 5];
}

/// The newest registration is at the head. An earlier client can finish its upload
/// after a later one, so the order of live player slots need not match the client list.
pub fn client_list_order(game: &Game) -> Vec<usize> {
    let mut order: Vec<_> = (0..game.clients.len()).collect();
    if game.appended_clients {
        order.sort_unstable_by_key(|&index| (game.clients[index].registration, index));
        order.reverse();
    }
    order
}

/// Exchange 0x5B and pet lists with each other controlled client in list order. Assign each of
/// their corpses with 0x8E. Finish with the entrant's own 0x5B and arena scores.
pub fn broadcast_player_join(game: &mut Game, entrant: usize) {
    for other in client_list_order(game) {
        if other == entrant || game.clients[other].unit.is_none() {
            continue;
        }
        let to_entrant = writers::player_join(&game.clients[other].join_record());
        let peer_pets = game.clients[other].pet_list.clone();
        let to_peer = writers::player_join(&game.clients[entrant].join_record());
        let entrant_pets = game.clients[entrant].pet_list.clone();
        game.clients[entrant].queue_packet(&to_entrant);
        for pet in &peer_pets {
            game.clients[entrant].queue_packet(pet);
        }
        game.clients[other].queue_packet(&to_peer);
        for pet in &entrant_pets {
            game.clients[other].queue_packet(pet);
        }
        let owner = game.clients[other].guid;
        let corpses: Vec<u32> = game.clients[other]
            .corpses
            .iter()
            .copied()
            .filter(|&corpse| corpse != u32::MAX)
            .collect();
        for corpse in corpses {
            game.clients[entrant].queue_packet(&writers::corpse_assign(true, owner, corpse));
        }
    }
    let own = writers::player_join(&game.clients[entrant].join_record());
    let pets = game.clients[entrant].pet_list.clone();
    game.clients[entrant].queue_packet(&own);
    for pet in &pets {
        game.clients[entrant].queue_packet(pet);
    }
    broadcast_score_on_join(game, entrant);
}

/// Send the unit's score to one client in 0x65.
fn update_player_kill_count(game: &mut Game, client: usize, unit: usize) {
    let packet = writers::score_update(game.clients[unit].guid, game.clients[unit].score as u16);
    game.clients[client].queue_packet(&packet);
}

/// Visit controlled in-game clients in list order. Mode 1 sends all scores to the recipient.
/// Mode 0 sends only changed scores of other players.
fn broadcast_kill_to_players(game: &mut Game, mode: u8, client: usize) {
    let own_unit = game.clients[client].unit.is_some().then_some(client);
    for other in client_list_order(game) {
        let peer = &game.clients[other];
        if peer.connection_state != STATE_IN_GAME || peer.unit.is_none() {
            continue;
        }
        if mode != 0 || (Some(other) != own_unit && peer.score_dirty) {
            update_player_kill_count(game, client, other);
        }
    }
}

/// Send all scores on join. Include the entrant's own score separately before state 4.
fn broadcast_score_on_join(game: &mut Game, entrant: usize) {
    broadcast_kill_to_players(game, 1, entrant);
    if game.clients[entrant].connection_state != STATE_IN_GAME
        && game.clients[entrant].unit.is_some()
    {
        update_player_kill_count(game, entrant, entrant);
    }
}

/// When scores are dirty, send the client's changed score first. Dead clients also receive
/// other players' changed scores.
pub fn update_player_kill_state(game: &mut Game, client: usize) {
    if !game.scores_dirty {
        return;
    }
    if game.clients[client].unit.is_some() && game.clients[client].score_dirty {
        update_player_kill_count(game, client, client);
    }
    if game.clients[client].dead {
        broadcast_kill_to_players(game, 0, client);
    }
}

fn add_score(game: &mut Game, player: usize, delta: i32) {
    let client = &mut game.clients[player];
    client.score = client.score.wrapping_add(delta);
    client.score_dirty = true;
    game.scores_dirty = true;
}

/// Apply arena scoring to a kill. Each adjustment marks the player and game scores dirty. Only
/// player units are linked here.
pub fn arena_kill_handler(game: &mut Game, killer: Combatant, victim: Combatant) {
    let arena = game.arena;
    match (killer, victim) {
        (Combatant::Player(killer), Combatant::Player(victim)) if killer == victim => {
            add_score(game, killer, arena.suicide);
            link_unit(game, killer);
        }
        (Combatant::Player(killer), Combatant::Player(victim)) => {
            add_score(game, killer, arena.player_kill);
            link_unit(game, victim);
            let victim_score = game.clients[victim].score;
            add_score(game, killer, arena.player_kill_percent.wrapping_mul(victim_score) / 100);
            link_unit(game, victim);
            add_score(game, victim, arena.player_death);
            link_unit(game, killer);
            let killer_score = game.clients[killer].score;
            add_score(game, victim, arena.player_death_percent.wrapping_mul(killer_score) / 100);
            link_unit(game, killer);
        }
        (Combatant::Player(killer), Combatant::Monster) => {
            add_score(game, killer, arena.monster_kill);
        }
        (Combatant::Monster, Combatant::Player(victim)) => {
            add_score(game, victim, arena.monster_death);
        }
        (Combatant::Monster, Combatant::Monster) => {}
    }
}

/// Prepend a relationship entry unless it already exists or refers to self. Initialize its
/// status from the other player's party membership.
pub fn add_player_entry(game: &mut Game, unit: usize, other: usize) {
    if unit == other {
        return;
    }
    let guid = game.clients[other].guid;
    let is_partied = u16::from(game.clients[other].party_id != NO_PARTY);
    let list = &mut game.clients[unit].player_list;
    if list.iter().any(|entry| entry.guid == guid) {
        return;
    }
    list.insert(
        0,
        PlayerListEntry {
            guid,
            is_partied,
            ..PlayerListEntry::default()
        },
    );
}

/// Send 0x8B to the recipient with the other player's GUID and party status from the
/// recipient's list. Skip matching GUIDs and missing entries.
pub fn send_relationship_status(game: &mut Game, unit: usize, other: usize) {
    let other_guid = game.clients[other].guid;
    if game.clients[unit].guid == other_guid {
        return;
    }
    let Some(entry) = game.clients[unit].list_entry(other_guid).copied() else {
        return;
    };
    let packet = writers::player_relationship(other_guid, entry.is_partied as u8);
    game.clients[unit].queue_packet(&packet);
}

/// Add mutual entries, send party information to the entrant and exchange relationship updates.
pub fn add_both_ways(game: &mut Game, unit: usize, entrant: usize) {
    add_player_entry(game, unit, entrant);
    add_player_entry(game, entrant, unit);
    let party = writers::player_party(game.clients[unit].guid, game.clients[unit].party_id);
    game.clients[entrant].queue_packet(&party);
    let entrant_guid = game.clients[entrant].guid;
    let unit_guid = game.clients[unit].guid;
    if unit != entrant
        && let Some(entry) = game.clients[unit].list_entry_mut(entrant_guid)
    {
        entry.is_partied = 0;
    }
    // Reflect the existing player's party membership in the entrant's list.
    let partied = game.clients[unit].party_id != NO_PARTY;
    if unit != entrant
        && let Some(entry) = game.clients[entrant].list_entry_mut(unit_guid)
    {
        entry.is_partied = u16::from(partied);
    }
    send_relationship_status(game, entrant, unit);
    send_relationship_status(game, unit, entrant);
    let flags: Vec<Vec<u8>> = game.clients[unit]
        .player_list
        .iter()
        .map(|entry| {
            writers::player_flags(unit_guid, entry.guid, entry.relationship_flags as u16)
        })
        .collect();
    for packet in flags {
        game.clients[entrant].queue_packet(&packet);
    }
}

/// Visit player buckets in `guid & 0x7F` order. Assume newest first within each bucket, using
/// client index as creation order. The order within a bucket is unverified.
pub fn player_unit_order(game: &Game) -> Vec<usize> {
    let mut order: Vec<usize> = (0..game.clients.len())
        .filter(|&index| game.clients[index].unit.is_some())
        .collect();
    order.sort_by_key(|&index| (game.clients[index].guid & 0x7F, std::cmp::Reverse(index)));
    order
}

/// Set up mutual relationships in player bucket order. A lone player receives only 0x8D with
/// their GUID and party ID.
pub fn broadcast_player_to_all_units(game: &mut Game, entrant: usize) {
    for unit in player_unit_order(game) {
        add_both_ways(game, unit, entrant);
    }
}

/// Broadcast to every in-game client unless `name1` is too long.
pub fn broadcast_event_message(game: &mut Game, event: &EventMessage) -> Result<(), Halt> {
    if !event.name1_fits() {
        return Ok(());
    }
    let packet = writers::system_message(event)?;
    for client in game
        .clients
        .iter_mut()
        .filter(|client| client.connection_state == STATE_IN_GAME)
    {
        client.queue_packet(&packet);
    }
    Ok(())
}

/// Send 0x5C to the remaining in-game clients after removing the departing client.
pub fn broadcast_player_leave(game: &mut Game, leaving: usize) {
    if game.clients[leaving].unit.is_none() {
        return;
    }
    let packet = writers::remove_client(game.clients[leaving].guid);
    for (_, client) in game
        .clients
        .iter_mut()
        .enumerate()
        .filter(|(index, client)| *index != leaving && client.connection_state == STATE_IN_GAME)
    {
        client.queue_packet(&packet);
    }
}

/// Insert the client at the head and shift timer and update-list indices to match.
pub fn insert_client_at_head(game: &mut Game, client: Client) {
    game.clients.insert(0, client);
    for timer in &mut game.timers {
        timer.client += 1;
    }
    for unit in &mut game.update_list {
        *unit += 1;
    }
}

/// Remove the client, its timers and its unit's update link. Shift later indices down.
pub fn remove_client(game: &mut Game, index: usize) -> Client {
    let client = game.clients.remove(index);
    game.timers.retain(|timer| timer.client != index);
    for timer in &mut game.timers {
        if timer.client > index {
            timer.client -= 1;
        }
    }
    game.update_list.retain(|&unit| unit != index);
    for unit in &mut game.update_list {
        if *unit > index {
            *unit -= 1;
        }
    }
    client
}

/// Update clients in list order.
pub fn update_clients(game: &mut Game) -> Result<(), Halt> {
    update_clients_with(game, &mut |_, _| Ok(()))
}

/// Run the application's `room_updates` at the start of each client update, before changed
/// stats. This covers adjacent removals, unit updates and room reveals.
pub fn update_clients_with(
    game: &mut Game,
    room_updates: &mut dyn FnMut(&mut Game, usize) -> Result<(), Halt>,
) -> Result<(), Halt> {
    update_clients_with_room_change(game, room_updates, &mut |_, _| Ok(()))
}

/// Extend [`update_clients_with`] with the room change callback of
/// [`update_single_client_with`].
pub fn update_clients_with_room_change(
    game: &mut Game,
    room_updates: &mut dyn FnMut(&mut Game, usize) -> Result<(), Halt>,
    room_change: &mut dyn FnMut(&mut Game, usize) -> Result<(), Halt>,
) -> Result<(), Halt> {
    update_clients_with_enter(game, room_updates, room_change, &mut |_, _| Ok(()))
}

/// Extend [`update_clients_with_room_change`] with application-owned membership. On the
/// transition from state 3 to 4, `enter` sends join, party and 0x5A event packets immediately
/// after the entrant's 0x04 and 0x48.
///
/// [`client_list_order`] visits the newest registrations first. Clients registered
/// before an entrant receive its membership packets before their own room updates.
pub fn update_clients_with_enter(
    game: &mut Game,
    room_updates: &mut dyn FnMut(&mut Game, usize) -> Result<(), Halt>,
    room_change: &mut dyn FnMut(&mut Game, usize) -> Result<(), Halt>,
    enter: &mut dyn FnMut(&mut Game, usize) -> Result<(), Halt>,
) -> Result<(), Halt> {
    for index in client_list_order(game) {
        if matches!(
            game.clients[index].connection_state,
            STATE_JOINING | STATE_IN_GAME | STATE_CHANGING_ACT
        ) && game.clients[index].unit.is_some()
        {
            room_updates(game, index)?;
        }
        match game.clients[index].connection_state {
            STATE_JOINING => {
                update_single_client_with(game, index, room_change)?;
                let client = &game.clients[index];
                if !(client.near_rooms_active && client.unit.is_some()) {
                    continue;
                }
                let client = &mut game.clients[index];
                client.queue.queue_load_complete(&writers::state_command(0x04));
                client.connection_state = STATE_IN_GAME;
                refresh_inventory(client);
                if game.application_membership {
                    enter(game, index)?;
                    continue;
                }
                broadcast_player_join(game, index);
                broadcast_player_to_all_units(game, index);
                let event = EventMessage::player_joined(
                    &game.clients[index].char_name,
                    &game.clients[index].account,
                );
                broadcast_event_message(game, &event)?;
            }
            STATE_IN_GAME => update_single_client_with(game, index, room_change)?,
            STATE_CHANGING_ACT => {
                update_single_client_with(game, index, room_change)?;
                let client = &mut game.clients[index];
                if client.near_rooms_active {
                    client.queue.queue_load_complete(&writers::state_command(0x04));
                    client.connection_state = STATE_IN_GAME;
                    if client.unit.is_some() {
                        refresh_inventory(client);
                        client.act_inventory_refreshed = client.linked;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Advance the frame, run player timers, update clients and clear linked units' update flags.
pub fn server_game_loop(game: &mut Game, now_ms: u32) -> Result<(), Halt> {
    game.frame = game.frame.wrapping_add(1);
    dispatch_player_timers(game);
    update_clients(game)?;
    process_unit_update_flags(game);
    if game.frame % QUEST_TIMER_FRAMES == 0 {
        super::quests::process_quest_timers(game, now_ms)?;
    }
    Ok(())
}

/// Send the vitals portion of a client's status update without the optional nearby bundle.
pub fn send_player_vital_stats(client: &mut Client, frame: u32) {
    let Client {
        room_ticker,
        basics,
        unit,
        queue,
        ..
    } = client;
    vitals::send_player_vital_stats(room_ticker, basics, unit.as_ref(), frame as i32, queue);
}
