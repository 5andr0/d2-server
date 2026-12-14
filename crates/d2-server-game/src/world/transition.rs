//! After movement, compare the player's room with the client's last room. Notify quests and process
//! NPC introductions on level changes. Swap activation before reading either adjacency list.
//!
//! Reveal new rooms in list order with 0x07, register the client and initialize each unit except
//! its own player. Then remove units in departing rooms, drop the client, stop monster AI and
//! regeneration when the last client leaves, and send 0x08. A warp that hides the old player room
//! also updates the player's own unit.
//!
//! Finally record the new room and its level's portal flag. Initial placement follows the same
//! sequence with no previous room. Units appear newest first because room insertion prepends.

#![cfg_attr(not(test), allow(dead_code))]

use std::io;

use crate::egress::{
    frame::{self, Game},
    overhead,
};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{
    generated::{TOWN_LEVEL, World},
    portal::{TOWN_PORTAL, WorldObject},
    warp_tile::WorldWarp,
};
use crate::{monster::live::{Area, State, Unit, combat}, path::{CollisionMap, DynamicPath, FLAG_ROOM_CHANGED}};

/// Player data used when revealing and hiding rooms.
#[derive(Clone, Debug, Default)]
pub(crate) struct PlayerUnit {
    /// Current room of the player.
    pub(crate) room: Option<usize>,
    /// The dynamic path position.
    pub(crate) position: [u16; 2],
    /// Initial values in [`INIT_ATTRIBUTE_STATS`] order.
    pub(crate) attributes: [i32; 5],
    /// Current movement packet for other clients.
    pub(crate) mode_to_others: Option<Vec<u8>>,
    /// For an entity move, the target room and SP1 packet for observers outside it.
    pub(crate) mode_near_target: Option<(u32, Vec<u8>)>,
    /// Insertion order shared with all other units in the room.
    pub(crate) room_link: u64,
    /// Player states. Send an empty list for `None`.
    pub(crate) state_list: Option<Vec<u8>>,
    /// Equipped items visible to other clients.
    pub(crate) items: Vec<Vec<u8>>,
}

const UNIT_PLAYER: u8 = 0;
const STAT_STRENGTH: u8 = 0;
const STAT_DEXTERITY: u8 = 2;
const STAT_LEVEL: u8 = 12;
const STAT_VELOCITYPERCENT: u8 = 67;
const STAT_ATTACKRATE: u8 = 68;
/// Attribute IDs in initialization packet order.
pub(crate) const INIT_ATTRIBUTE_STATS: [u8; 5] = [STAT_VELOCITYPERCENT, STAT_ATTACKRATE, STAT_LEVEL, STAT_STRENGTH, STAT_DEXTERITY];

/// Read the parts of a player reveal owned by the area. A skill can change rooms
/// before the world walker has copied the new position.
pub(crate) fn live_player(st: &State, game: &Game, client: usize, unit: &Unit) -> PlayerUnit {
    let costs = st.loot.as_ref().map_or(&[][..], |loot| &loot.data.tables.stat_costs[..]);
    let states = unit.states.for_player_update(&st.rules.states, unit.guid, game.clients[client].unit.as_ref());
    PlayerUnit {
        room: unit.room.map(|room| room as usize),
        position: [unit.pos.0 as u16, unit.pos.1 as u16],
        attributes: init_attributes(unit.base_stats(), costs),
        room_link: unit.room_link,
        state_list: Some(crate::monster::states::list_packet(UNIT_PLAYER, unit.guid, &states, &st.rules.states)),
        items: st.loot.as_ref().map(|loot| loot.all_items_for_observer(client, unit.guid)).unwrap_or_default(),
        ..Default::default()
    }
}

/// Read base attributes without item, state or skill bonuses. Missing stats read zero. Apply each
/// present stat's minimum when cost rows are available.
pub(crate) fn init_attributes(base: &std::collections::BTreeMap<u32, i32>, costs: &[crate::item::statlist::StatCost]) -> [i32; 5] {
    INIT_ATTRIBUTE_STATS.map(|stat| match base.get(&u32::from(stat)) {
        None => 0,
        Some(&value) => costs.get(usize::from(stat)).map_or(value, |cost| cost.min_accr_floor(value)),
    })
}

/// On load, attack rate and velocity percent start at 100 alongside the saved level, strength and
/// dexterity.
pub(crate) fn loaded_base(level: u16, strength: i32, dexterity: i32) -> std::collections::BTreeMap<u32, i32> {
    [(STAT_STRENGTH, strength), (STAT_DEXTERITY, dexterity), (STAT_LEVEL, i32::from(level)), (STAT_VELOCITYPERCENT, 100), (STAT_ATTACKRATE, 100)]
        .into_iter()
        .map(|(stat, value)| (u32::from(stat), value))
        .collect()
}

/// Initialize another player with assignment (0x59), roster (0x75), attributes (0x20), equipment,
/// states (0xAA), current mode, queued unit messages and hover text (0x76 when empty).
pub(crate) fn player_init(game: &Game, area: Option<&Area>, players: &[PlayerUnit], unit: usize, recipient: usize) -> Vec<Vec<u8>> {
    player_init_packets(game, area.map(|area| &area.st), &players[unit], unit, recipient)
}

fn player_init_packets(game: &Game, st: Option<&State>, player: &PlayerUnit, unit: usize, recipient: usize) -> Vec<Vec<u8>> {
    let client = &game.clients[unit];
    let [x, y] = player.position;
    let mut out = vec![
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id: client.guid,
            class_id: client.class,
            name: client.char_name.clone(),
            x,
            y,
        })
        .encode(),
        roster_update(game, recipient, unit),
    ];
    for (stat, value) in INIT_ATTRIBUTE_STATS.into_iter().zip(player.attributes) {
        out.push(ServerMessage::UnitStat(s2c::UnitStat { unit_id: client.guid, stat, value }).encode());
    }
    out.extend(player.items.iter().cloned());
    out.push(player.state_list.clone().unwrap_or_else(|| {
        // An empty state list: the 0xFF terminator only.
        let mut states = vec![0xAA, UNIT_PLAYER];
        states.extend_from_slice(&client.guid.to_le_bytes());
        states.extend_from_slice(&[8, 0xFF]);
        states
    }));
    let mode = if unit == recipient {
        None
    } else {
        game.clients[recipient].observer_mode(player.mode_to_others.as_deref(), player.mode_near_target.as_ref())
    };
    if let Some(st) = st
        && let Some(live) = st.units.iter().find(|u| u.kind == u32::from(UNIT_PLAYER) && u.client == Some(unit))
    {
        out.extend(combat::player_init_messages(st, game, recipient, live, mode));
    } else {
        out.extend(mode.map(<[u8]>::to_vec));
    }
    out.extend(overhead::hover_text_for(game, unit, recipient));
    out
}

/// Roster packet 0x75 carries GUID, party and level followed by relationship flags and party state
/// from the recipient's perspective. Missing relationships default to zero.
fn roster_update(game: &Game, recipient: usize, unit: usize) -> Vec<u8> {
    let target = &game.clients[unit];
    let entry = game.clients[recipient].list_entry(target.guid);
    crate::egress::writers::roster_update(
        target.guid,
        target.party_id,
        u16::from(target.level),
        entry.map_or(0, |entry| entry.relationship_flags as u16),
        entry.map_or(0, |entry| entry.is_partied),
    )
}

/// One entry in the room list shared by reveal and removal.
enum RoomUnit {
    Player(usize),
    Corpse(usize),
    Item(usize),
    Monster(usize),
    Missile(s2c::Missile),
    Object(usize),
    Warp(WorldWarp),
}

fn remove_player(guid: u32) -> Vec<u8> {
    ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_PLAYER, unit_id: guid }).encode()
}

/// Reconstruct the room's head-first list. Reveals skip known monsters, while hides
/// include every resident. Players use their path room before their client changes rooms.
fn room_units(
    world: &World<'_>,
    room: usize,
    players: &[PlayerUnit],
    entering_client: Option<usize>,
    monsters: Vec<(u64, usize)>,
    area: Option<&Area>,
) -> impl Iterator<Item = RoomUnit> + use<> {
    let global_room = world.global_room(room);
    let mut units = Vec::new();
    units.extend(players.iter().enumerate().filter_map(|(index, player)| {
        (Some(index) != entering_client && player.room == Some(global_room)).then_some((player.room_link, RoomUnit::Player(index)))
    }));
    // Resolving a portal during reveal can append restored objects to the world.
    units.extend(world.objects.iter().enumerate().rev().filter_map(|(id, object)| {
        (object.room == room).then_some((object.room_link, RoomUnit::Object(id)))
    }));
    units.extend(world.room_warps(room).into_iter().map(|warp| (warp.room_link, RoomUnit::Warp(warp))));
    if let Some(area) = area {
        units.extend(area.st.combat.corpses.iter().enumerate().filter_map(|(id, body)| {
            (body.room == Some(global_room as u32) && body.room_link != 0).then_some((body.room_link, RoomUnit::Corpse(id)))
        }));
        if let Some(loot) = &area.st.loot {
            units.extend(loot.room_item_links(global_room as u32, entering_client).map(|(link, id)| (link, RoomUnit::Item(id))));
        }
        // Only the reveal pass skips the controlled player and assigns missiles.
        if entering_client.is_some() {
            units.extend(combat::room_missiles(&area.st, global_room).map(|(link, packet)| (link, RoomUnit::Missile(packet))));
        }
    }
    // Stable ties keep the placeholder ahead of its newest-first piles.
    units.sort_by_key(|(link, _)| std::cmp::Reverse(*link));
    // The area already supplies monsters in descending link order.
    let mut units = units.into_iter().peekable();
    let mut monsters = monsters.into_iter().peekable();
    std::iter::from_fn(move || {
        if let Some(&(stamp, _)) = monsters.peek()
            && units.peek().is_none_or(|(link, _)| stamp >= *link)
        {
            return monsters.next().map(|(_, id)| RoomUnit::Monster(id));
        }
        units.next().map(|(_, unit)| unit)
    })
}

/// A room transfer stays pending until the old and new observers have been reconciled,
/// even if both sets contain only the owner. Keep the previous room on the path.
pub(crate) fn update_player_path_visibility(
    game: &mut Game,
    area: Option<&Area>,
    players: &[PlayerUnit],
    unit: usize,
    path: &mut DynamicPath,
) {
    let Some(new) = path.room else { return };
    if path.flags & FLAG_ROOM_CHANGED == 0 || path.room_next == Some(new) {
        return;
    }
    update_room_client_visibility_with_area(game, area, players, unit, path.room_next, new);
    path.flags &= !FLAG_ROOM_CHANGED;
}

/// Notify other clients whose visibility changed when the player moved. New observers receive
/// initialization, former observers receive 0x0A. Return the clients that received initialization.
pub(crate) fn update_room_client_visibility(game: &mut Game, players: &[PlayerUnit], unit: usize, old: Option<usize>, new: usize) -> Vec<usize> {
    update_room_client_visibility_with_area(game, None, players, unit, old, new)
}

pub(crate) fn update_room_client_visibility_with_area(
    game: &mut Game,
    area: Option<&Area>,
    players: &[PlayerUnit],
    unit: usize,
    old: Option<usize>,
    new: usize,
) -> Vec<usize> {
    update_visibility(game, unit, old, new, |game, index| player_init(game, area, players, unit, index))
}

/// A cast updates its observers immediately, while they still hold their old room lists.
pub(crate) fn teleport_visibility(game: &mut Game, st: &State, caster: &Unit, client: usize, old: Option<u32>, new: u32) {
    let mut snapshot = None;
    update_visibility(game, client, old.map(|room| room as usize), new as usize, |game, index| {
        let player = snapshot.get_or_insert_with(|| live_player(st, game, client, caster));
        player_init_packets(game, Some(st), player, client, index)
    });
}

fn update_visibility(
    game: &mut Game,
    unit: usize,
    old: Option<usize>,
    new: usize,
    mut init: impl FnMut(&Game, usize) -> Vec<Vec<u8>>,
) -> Vec<usize> {
    let mut inits = Vec::new();
    for index in 0..game.clients.len() {
        if index == unit {
            continue;
        }
        let client = &game.clients[index];
        let holds = |room: Option<usize>| room.is_some_and(|room| client.room == Some(room as u32) || client.adjacent_rooms.contains(&(room as u32)));
        let (in_new, in_old) = (holds(Some(new)), holds(old));
        if in_new && !in_old {
            for packet in init(game, index) {
                game.clients[index].queue_packet(&packet);
            }
            inits.push(index);
        } else if in_old && !in_new {
            let packet = remove_player(game.clients[unit].guid);
            game.clients[index].queue_packet(&packet);
        }
    }
    inits
}

/// During act travel, send 0x0A to every other client that could see the departing player.
pub(crate) fn clear_room_client_visibility(game: &mut Game, unit: usize, old: Option<usize>) {
    let Some(old) = old else { return };
    let old_u32 = old as u32;
    let packet = remove_player(game.clients[unit].guid);
    for index in 0..game.clients.len() {
        if index == unit {
            continue;
        }
        let client = &game.clients[index];
        if client.room == Some(old_u32) || client.adjacent_rooms.contains(&old_u32) {
            game.clients[index].queue_packet(&packet);
        }
    }
}

/// What one room change did, for the host report.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct RoomChange {
    pub(crate) client: usize,
    pub(crate) frame: u32,
    pub(crate) old: Option<usize>,
    pub(crate) new: usize,
    pub(crate) revealed: Vec<usize>,
    pub(crate) hidden: Vec<usize>,
    /// A level change triggered quests and NPC introductions.
    pub(crate) level_entry: Option<(i32, i32)>,
    /// NPC introductions queued a 0x91 packet.
    pub(crate) npc_flags: bool,
    /// Hiding the player's previous room triggered a self update.
    pub(crate) own_room_hidden: bool,
}

/// Act I NPC IDs in packet order with their saved introduction bits.
const ACT_ONE_NPCS: [(u16, u8); 6] = [(0x94, 2), (0x9a, 5), (0x96, 3), (0x93, 1), (0x9b, 4), (0x109, 6)];

/// Build 0x91 only if the player has met at least one Act I NPC.
pub(crate) fn act_one_npc_flags(saved_intro: u8) -> Option<Vec<u8>> {
    let flags: Vec<u16> =
        ACT_ONE_NPCS.into_iter().filter_map(|(id, bit)| (saved_intro & (1 << bit) != 0).then_some(id)).collect();
    (!flags.is_empty()).then(|| ServerMessage::ActNpcFlags(s2c::ActNpcFlags { act: 0, flags }).encode())
}

pub(crate) fn map_reveal(world: &World<'_>, room: usize) -> Vec<u8> {
    let r = world.rooms[room];
    ServerMessage::RoomAdd(s2c::RoomAdd { x: r.origin[0] as u16, y: r.origin[1] as u16, area: r.level as u8 }).encode()
}

fn map_hide(world: &World<'_>, room: usize) -> Vec<u8> {
    let r = world.rooms[room];
    ServerMessage::RoomRemove(s2c::RoomRemove { x: r.origin[0] as u16, y: r.origin[1] as u16, area: r.level as u8 }).encode()
}

/// Fresh quests send no packets between town and the Blood Moor. Leaving town updates NPCs
/// silently. Returning queues the saved Act I introductions.
pub(crate) fn level_entry(game: &mut Game, index: usize, new_level: i32, saved_intro: u8) -> bool {
    if new_level != TOWN_LEVEL {
        return false;
    }
    match act_one_npc_flags(saved_intro) {
        Some(packet) => {
            game.clients[index].queue_packet(&packet);
            true
        }
        None => false,
    }
}

/// Apply a room change for one client. During initial placement the world still owns collision and
/// the live area is absent. The player list includes the moving client.
pub(crate) fn on_client_room_change(
    world: &mut World<'_>,
    area: Option<&mut Area>,
    game: &mut Game,
    players: &[PlayerUnit],
    index: usize,
    new: usize,
) -> io::Result<RoomChange> {
    let old = game.clients[index].room.and_then(|room| world.local_room(room as usize));
    let mut change = RoomChange { client: index, frame: game.frame, old, new, ..RoomChange::default() };
    if old == Some(new) {
        return Ok(change);
    }
    change_rooms(world, area, game, players, index, Some(new), &mut change)?;
    Ok(change)
}

/// Hide the entire old neighborhood before changing acts. Return the hidden rooms and leave the
/// client without a room.
pub(crate) fn clear_client_room(
    world: &mut World<'_>,
    area: Option<&mut Area>,
    game: &mut Game,
    players: &[PlayerUnit],
    index: usize,
) -> io::Result<Vec<usize>> {
    let Some(old) = game.clients[index].room.and_then(|room| world.local_room(room as usize)) else {
        return Ok(Vec::new());
    };
    let mut change = RoomChange { client: index, frame: game.frame, old: Some(old), new: old, ..RoomChange::default() };
    change_rooms(world, area, game, players, index, None, &mut change)?;
    Ok(change.hidden)
}

fn change_rooms(
    world: &mut World<'_>,
    mut area: Option<&mut Area>,
    game: &mut Game,
    players: &[PlayerUnit],
    index: usize,
    new: Option<usize>,
    change: &mut RoomChange,
) -> io::Result<()> {
    let old = change.old;
    let act = crate::quest::act_of_level(world.town_level);
    let room_base = world.room_base;
    let room_count = world.rooms.len();
    match area.as_deref_mut() {
        Some(area) => area
            .map_mut()
            .with_act_slice(room_base, room_count, act, |local_map| world.swap_active(local_map, old, new))?,
        None => {
            let mut map: CollisionMap = world.map.take().expect("the world holds the map before the area");
            let result = world.swap_active(&mut map, old, new);
            world.map = Some(map);
            result?;
        }
    }
    let new_list = new.map(|new| world.adjacent(new).to_vec()).unwrap_or_default();
    let old_list = old.map(|room| world.adjacent(room).to_vec()).unwrap_or_default();
    for &room in &new_list {
        if old_list.contains(&room) {
            continue;
        }
        let global_room = world.global_room(room);
        // Reveal the room before sending its units.
        let packet = map_reveal(world, room);
        game.clients[index].queue_packet(&packet);
        world.clients[room] += 1;
        // Later rooms in this transition can already target units in this room.
        // Keep the old rooms visible until their individual removal below.
        let visible = &mut game.clients[index].adjacent_rooms;
        if !visible.contains(&(global_room as u32)) {
            visible.push(global_room as u32);
        }
        let monsters = area
            .as_deref_mut()
            .map(|area| area.prepare_room_reveal(index, global_room as u32, world.clients[room]))
            .unwrap_or_default();
        for unit in room_units(world, room, players, Some(index), monsters, area.as_deref()) {
            match unit {
                RoomUnit::Player(player) => {
                    for packet in player_init(game, area.as_deref(), players, player, index) {
                        game.clients[index].queue_packet(&packet);
                    }
                }
                RoomUnit::Corpse(id) => {
                    if let Some(area) = area.as_deref_mut() {
                        area.reveal_corpse(game, index, id);
                    }
                }
                RoomUnit::Item(id) => {
                    if let Some(loot) = area.as_deref_mut().and_then(|area| area.st.loot.as_mut()) {
                        for packet in loot.item_init_packets(id, index) {
                            game.clients[index].queue_packet(&packet);
                        }
                    }
                }
                RoomUnit::Monster(id) => {
                    if let Some(area) = area.as_deref_mut() {
                        area.reveal_monster(game, index, id);
                    }
                }
                RoomUnit::Missile(packet) => game.clients[index].queue_packet(&ServerMessage::Missile(packet).encode()),
                RoomUnit::Warp(warp) => game.clients[index].queue_packet(&warp.init_packet()),
                RoomUnit::Object(id) => {
                    let object = &world.objects[id];
                    if object.class == TOWN_PORTAL
                        && object.shape.sub_class & 4 != 0
                        && let Some(pair) = object.pair
                        && let Some(area) = area.as_deref_mut()
                    {
                        let guid = object.guid;
                        let loot = area.st.loot.as_mut();
                        let mut spawns = area.st.map.with_act_slice(room_base, room_count, act, |map| {
                            world.prepare_portal_pair(map, loot, pair)
                        })?;
                        let count = players.iter().filter(|player| player.room.is_some()).count();
                        crate::character::live_world::hand_portal_spawns(world, area, game, guid, &mut spawns, count)?;
                    }
                    for packet in world.objects[id].init_packets(game) {
                        game.clients[index].queue_packet(&packet);
                    }
                }
            }
        }
        if let Some(area) = area.as_deref_mut() {
            area.reveal_room_items(game, index, global_room as u32);
        }
        change.revealed.push(room);
    }
    for &room in &old_list {
        if new_list.contains(&room) {
            continue;
        }
        let global_room = world.global_room(room);
        // Remove every unit before hiding the room. The client's own player has already left.
        let monsters = area.as_deref().map(|area| area.clear_order(global_room as u32)).unwrap_or_default();
        for unit in room_units(world, room, players, None, monsters, area.as_deref()) {
            let packet = match unit {
                RoomUnit::Player(player) => remove_player(game.clients[player].guid),
                RoomUnit::Corpse(id) => {
                    if let Some(area) = area.as_deref_mut() {
                        area.remove_corpse_for(game, index, id);
                    }
                    continue;
                }
                RoomUnit::Item(id) => {
                    let Some(loot) = area.as_deref_mut().and_then(|area| area.st.loot.as_mut()) else { continue };
                    let Some(packet) = loot.items[id].clear_room_view(index, global_room as u32) else { continue };
                    packet
                }
                RoomUnit::Missile(_) => continue,
                RoomUnit::Object(id) => WorldObject::remove_packet(world.objects[id].guid),
                RoomUnit::Warp(warp) => WorldWarp::remove_packet(warp.guid),
                RoomUnit::Monster(id) => {
                    if let Some(area) = area.as_deref_mut() {
                        area.remove_monster_for(game, index, id);
                    }
                    continue;
                }
            };
            game.clients[index].queue_packet(&packet);
        }
        world.clients[room] = world.clients[room].saturating_sub(1);
        game.clients[index].adjacent_rooms.retain(|&id| id != global_room as u32);
        let last = world.clients[room] == 0;
        if let Some(area) = area.as_deref_mut() {
            area.clear_room(game, index, global_room as u32, last);
        }
        let packet = map_hide(world, room);
        game.clients[index].queue_packet(&packet);
        if old == Some(room) {
            frame::packet_update_for_client(game, index, index);
            change.own_room_hidden = true;
        }
        change.hidden.push(room);
    }
    let client = &mut game.clients[index];
    client.room = new.map(|new| world.global_room(new) as u32);
    client.unit_room = None;
    client.adjacent_rooms = new_list.iter().map(|&room| world.global_room(room) as u32).collect();
    if let Some(new) = new {
        let flag = world.portal_flag(world.rooms[new].level);
        world.portal_flags[index] |= flag;
    }
    Ok(())
}

/// Apply a room change using the player's current room.
pub(crate) fn update_client_room(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    players: &[PlayerUnit],
    index: usize,
    saved_intro: u8,
) -> io::Result<Option<RoomChange>> {
    let Some(new) = players[index].room.and_then(|room| world.local_room(room)) else { return Ok(None) };
    let old = game.clients[index].room.and_then(|room| world.local_room(room as usize));
    if old == Some(new) {
        return Ok(None);
    }
    let old_level = old.map(|room| world.rooms[room].level);
    let new_level = world.rooms[new].level;
    let mut level_entry_seen = None;
    let mut npc_flags = false;
    if old_level != Some(new_level) {
        level_entry_seen = Some((old_level.unwrap_or(0), new_level));
        npc_flags = level_entry(game, index, new_level, saved_intro);
    }
    let mut change = on_client_room_change(world, Some(area), game, players, index, new)?;
    change.level_entry = level_entry_seen;
    change.npc_flags = npc_flags;
    Ok(Some(change))
}

#[cfg(test)]
#[path = "path_visibility_tests.rs"]
mod path_visibility_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        egress::frame::Client,
        monster::live::SpawnSpec,
        unit_guids::next_room_link,
        world::{generated::{MOOR_LEVEL, WorldSource}, object_ops_tests::populated_world, tests::installed},
    };
    use d2_gs::{d2gs_messages::{FrameLen, s2c_frame_len}, monsters::{self, MonsterPacket}};

    fn client(guid: u32) -> Client {
        Client { guid, char_name: format!("Peer{guid}").into_bytes(), ..Client::default() }
    }

    #[test]
    fn moving_player_only_updates_peers_gaining_or_losing_its_room() {
        let mut game = Game::default();
        game.clients = (1..=4).map(client).collect();
        game.clients[1].adjacent_rooms = vec![100];
        game.clients[2].adjacent_rooms = vec![100, 101];
        game.clients[3].adjacent_rooms = vec![101];
        let mut players = vec![PlayerUnit::default(); 4];
        players[0].room = Some(101);
        players[0].room_link = next_room_link();

        assert_eq!(update_room_client_visibility(&mut game, &players, 0, Some(100), 101), [3]);
        assert!(game.clients[0].queue.chain().concat().is_empty());
        assert_eq!(game.clients[1].queue.chain().concat(), remove_player(1));
        assert!(game.clients[2].queue.chain().concat().is_empty());
        assert_eq!(game.clients[3].queue.chain().concat(), player_init(&game, None, &players, 0, 3).concat());
    }

    fn unit_order(client: &Client, removing: bool) -> Vec<(u8, u32)> {
        let bytes = client.queue.chain().concat();
        let mut rest = bytes.as_slice();
        let mut order = Vec::new();
        while !rest.is_empty() {
            let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("incomplete room packet") };
            let (packet, tail) = rest.split_at(size);
            rest = tail;
            if packet[0] == 0xAC {
                assert!(!removing);
                let Some((MonsterPacket::Assign(unit), _)) = monsters::decode(packet).unwrap() else { panic!("monster assignment") };
                order.push((1, unit.id.0));
                continue;
            }
            match ServerMessage::decode(packet) {
                Ok(ServerMessage::CreatePlayer(unit)) if !removing => order.push((UNIT_PLAYER, unit.unit_id)),
                Ok(ServerMessage::ItemWorld(item)) if !removing => order.push((4, item.item_id)),
                Ok(ServerMessage::WorldObject(unit)) if !removing => order.push((unit.unit_type, unit.unit_id)),
                Ok(ServerMessage::AssignWarp(unit)) if !removing => order.push((unit.unit_type, unit.unit_id)),
                Ok(ServerMessage::Missile(unit)) => {
                    assert!(!removing);
                    // Missiles carry their class and the owner's GUID, no missile GUID.
                    order.push((3, u32::from(unit.missile)));
                }
                Ok(ServerMessage::RemoveUnit(unit)) if removing => order.push((unit.unit_type, unit.unit_id)),
                _ => {}
            }
        }
        order
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn revealing_a_town_portal_checks_the_occupied_field_room_once_per_reveal() {
        use crate::world::portal::{Hostility, PortalOperate};

        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, mut map) = populated_world(&source, stage);
        world.add_players(2);
        world.clients.fill(0);
        let field = world.rooms.iter().position(|room| room.level == MOOR_LEVEL).unwrap();
        world.clients[field] = 1;
        let at = world.rooms[field].origin.map(|tile| tile * 5 + 5);
        let (outbound, inbound) = world.spawn_portal_at(
            &mut map, field, at, TOWN_LEVEL, TOWN_PORTAL, crate::quest::PortalReturn::Standard, &mut Vec::new(),
        ).unwrap().unwrap();
        for guid in [outbound, inbound] {
            world.object_mut(guid).unwrap().timer_owner = Some(1);
        }
        world.unique_ids[0] = Some(outbound);
        let town = world.object(inbound).unwrap().room;
        let mut game = Game::default();
        game.clients = vec![client(1), client(2)];
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);
        let players = [town, field].map(|room| PlayerUnit { room: Some(room), ..PlayerUnit::default() });
        let mut expected = world.population.active(field).unwrap().seed.clone();
        for reveal in 0..2 {
            expected.draw();
            on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 0, town).unwrap();
            assert!(unit_order(&game.clients[0], false).contains(&(2, inbound)));
            assert_eq!(area.ai_ext().rooms[&(field as u32)].seed, expected);
            on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 0, town).unwrap();
            if reveal == 0 {
                clear_client_room(&mut world, Some(&mut area), &mut game, &players, 0).unwrap();
                game.clients[0].queue = Default::default();
            }
            assert_eq!(world.population.active(field).unwrap().seed, expected);
        }
        // Using the visible portal resolves its partner again before travel.
        let outcome = world.operate_portal(
            area.map_mut(), None, 0, 1, town, inbound, 5000, Hostility::default(), &|_| None, &[], true, &mut Vec::new(),
        ).unwrap();
        assert!(matches!(outcome, PortalOperate::Destination { room: Some(dest), .. } if dest == field));
        expected.draw();
        assert_eq!(world.population.active(field).unwrap().seed, expected);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn missile_reveal_interleaves_units_only_for_entering_clients_and_repeats_after_hide() {
        use combat::{CombatRules, MissileArgs, MissileRow};

        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, map) = populated_world(&source, stage);
        let object = world.objects.iter().find(|o| world.rooms[o.room].level == MOOR_LEVEL).unwrap().clone();
        let (room, position, object_id) = (object.room, object.position, object.guid);
        world.objects = vec![object];
        world.warps.clear();
        world.clients.fill(0);
        world.add_players(3);
        let mut game = Game::default();
        game.clients = (1..=3).map(client).collect();
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);
        let [x, y] = position;
        let spawn = SpawnSpec { guid: 42, room: room as u32, x, y, seed: (101, 202), class: None, creation_level: None };
        area.add_spawns(&game, &[spawn], 3);
        let player = || PlayerUnit { room: Some(room), room_link: next_room_link(), ..PlayerUnit::default() };
        let mut players = [player(), PlayerUnit::default(), PlayerUnit::default()];
        on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 0, room).unwrap();
        game.clients[0].queue = Default::default();

        let mut rules = CombatRules::default();
        rules.missiles = vec![MissileRow { flags: 0x20, range: 37, ..Default::default() }; 3];
        rules.missiles[0].flags = 0;
        area.st.combat.rules = Some(rules);
        let launch = |area: &mut Area, id| {
            area.with_ctx(|ctx| ctx.creating_missile(0, &MissileArgs {
                id, skill: 0, level: 1, origin: None, aim: (x + 1, y + 1), activate: None, flag2: false,
                quantity: -1, velocity: None, frames: None, sub_loop: None,
            })).unwrap();
        };
        launch(&mut area, 1);
        world.warps = vec![WorldWarp { guid: 41, room, class: 4, position, room_link: next_room_link() }];
        area.add_spawns(&game, &[SpawnSpec { guid: 43, ..spawn }], 3);
        launch(&mut area, 0);
        players[1] = player();
        launch(&mut area, 2);
        let seed = area.st.combat.game_seed.read();
        on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 1, room).unwrap();
        assert_eq!(unit_order(&game.clients[1], false), [(3, 2), (1, 43), (5, 41), (3, 1), (0, 1), (1, 42), (2, object_id)]);
        game.clients[1].queue = Default::default();
        players[2] = player();
        let expected = [(3, 2), (0, 2), (1, 43), (5, 41), (3, 1), (0, 1), (1, 42), (2, object_id)];
        for _ in 0..2 {
            on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 2, room).unwrap();
            assert_eq!(unit_order(&game.clients[2], false), expected);
            game.clients[2].queue = Default::default();
            on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 2, room).unwrap();
            assert!(game.clients[2].queue.chain().concat().is_empty());
            players[2].room = None;
            clear_client_room(&mut world, Some(&mut area), &mut game, &players, 2).unwrap();
            assert_eq!(unit_order(&game.clients[2], true), [(0, 2), (1, 43), (5, 41), (0, 1), (1, 42), (2, object_id)]);
            game.clients[2].queue = Default::default();
            players[2] = player();
        }
        assert!(game.clients[..2].iter().all(|client| client.queue.chain().concat().is_empty()));
        assert_eq!(area.st.combat.game_seed.read(), seed);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn bodies_keep_their_room_positions_across_frame_cleanup_and_viewer_changes() {
        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, map) = populated_world(&source, stage);
        let object = world.objects.iter().find(|o| world.rooms[o.room].level == MOOR_LEVEL).unwrap();
        let (room, [x, y]) = (object.room, object.position);
        world.objects.clear();
        world.warps.clear();
        world.clients.fill(0);
        world.add_players(2);
        let mut owner = crate::world::tests::world_client(1, b"Owner", [x, y], 0, 0);
        owner.client.unit.as_mut().unwrap().position = (x as u32, y as u32);
        let mut game = Game::default();
        game.clients = vec![owner.client, client(2)];
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &game, &[owner.player], &[], world.region(), map);
        area.place_loaded_body(0, 3, (x, y), Some(room as u32));
        let spawn = SpawnSpec { guid: 42, room: room as u32, x, y, seed: (101, 202), class: None, creation_level: None };
        area.add_spawns(&game, &[spawn], 2);
        area.place_loaded_body(0, 4, (x, y), Some(room as u32));

        let mut players = [PlayerUnit::default(), PlayerUnit::default()];
        let expected = [(0, 4), (1, 42), (0, 3)];
        players[0].room = Some(room);
        players[0].room_link = next_room_link();
        on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 0, room).unwrap();
        assert_eq!(unit_order(&game.clients[0], false), expected);
        game.clients[0].queue = Default::default();
        area.clear_update_data();

        players[1].room = Some(room);
        players[1].room_link = next_room_link();
        on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 1, room).unwrap();
        assert_eq!(unit_order(&game.clients[1], false), [(0, 1), (0, 4), (1, 42), (0, 3)]);
        game.clients[1].queue = Default::default();
        // Room entry initializes both bodies immediately. Only the previous frame's
        // viewers qualify for inventory updates until all clients finish this frame.
        assert!(area.st.combat.corpses.iter().all(|body| body.was_visible_to(0) && !body.was_visible_to(1)));
        players[0].room = None;
        clear_client_room(&mut world, Some(&mut area), &mut game, &players, 0).unwrap();
        assert_eq!(unit_order(&game.clients[0], true), [(0, 2), (0, 4), (1, 42), (0, 3)]);
        assert!(game.clients[1].queue.chain().concat().is_empty());
        assert!(area.st.combat.corpses.iter().all(|body| !body.was_visible_to(0) && !body.was_visible_to(1)));

        area.clear_update_data();
        assert!(area.st.combat.corpses.iter().all(|body| !body.was_visible_to(0) && body.was_visible_to(1)));
        players[1].room = None;
        clear_client_room(&mut world, Some(&mut area), &mut game, &players, 1).unwrap();
        assert_eq!(unit_order(&game.clients[1], true), expected);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn ground_items_keep_their_room_order_across_frame_cleanup_and_late_reveal() {
        use crate::item::ground::{Loot, LootData};

        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, map) = populated_world(&source, stage);
        let object = world.objects.iter().find(|o| world.rooms[o.room].level == MOOR_LEVEL).unwrap().clone();
        let (room, [x, y], object_id) = (object.room, object.position, object.guid);
        let global = world.global_room(room) as u32;
        world.objects = vec![object];
        world.warps.clear();
        world.clients.fill(0);
        world.add_players(2);
        let mut game = Game::default();
        game.clients = vec![client(1), client(2)];
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);
        let mut loot = Loot::new(std::sync::Arc::new(LootData::load(&mut archives).unwrap()), 1);
        let mut floor = crate::item::drop_spot::open_area(global as usize, (x - 10, y - 10), 20);
        let cap = loot.place(&mut floor, *b"cap ", (x + 1, y), global, true, None).unwrap();
        let spawn = SpawnSpec { guid: 42, room: global, x, y, seed: (101, 202), class: None, creation_level: None };
        area.add_spawns(&game, &[spawn], 2);
        assert_eq!(loot.spawn_gold_piles(&mut floor, (x, y), global, true, 75), [75]);
        let pile = loot.items.last().unwrap().item.guid;
        world.warps = vec![WorldWarp { guid: 41, room, class: 4, position: [x, y], room_link: next_room_link() }];
        area.st.loot = Some(loot);

        let players = [PlayerUnit::default(), PlayerUnit::default()];
        let first = [(5, 41), (4, pile), (1, 42), (4, cap), (2, object_id)];
        on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 0, room).unwrap();
        assert_eq!(unit_order(&game.clients[0], false), first);
        game.clients[0].queue = Default::default();
        let loot = area.st.loot.as_mut().unwrap();
        loot.clear_update_data();
        loot.end_frame();

        // The second viewer enters after a new drop, before the first viewer sees it.
        let gem = loot.place(&mut floor, *b"gcv ", (x - 1, y), global, true, None).unwrap();
        let second = [(4, gem), (5, 41), (4, pile), (1, 42), (4, cap), (2, object_id)];
        on_client_room_change(&mut world, Some(&mut area), &mut game, &players, 1, room).unwrap();
        assert_eq!(unit_order(&game.clients[1], false), second);
        game.clients[1].queue = Default::default();
        clear_client_room(&mut world, Some(&mut area), &mut game, &players, 0).unwrap();
        assert_eq!(unit_order(&game.clients[0], true), first);
        assert!(area.st.loot.as_ref().unwrap().items.iter().all(|ground| ground.revealed == [1]));
        clear_client_room(&mut world, Some(&mut area), &mut game, &players, 1).unwrap();
        assert_eq!(unit_order(&game.clients[1], true), second);
        assert!(area.st.loot.as_ref().unwrap().items.iter().all(|ground| ground.revealed.is_empty()));
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn room_entry_and_departure_keep_drops_between_earlier_and_later_objects() {
        use crate::item::ground::{Loot, LootData};

        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, map) = populated_world(&source, stage);
        let template = world.objects.iter().find(|o| world.rooms[o.room].level == MOOR_LEVEL).unwrap().clone();
        let room = template.room;
        let global = world.global_room(room) as u32;
        let r = world.rooms[room];
        let [x, y] = [(r.origin[0] + r.size[0] / 2) * 5, (r.origin[1] + r.size[1] / 2) * 5];
        world.objects.clear();
        world.warps.clear();
        world.clients.fill(0);
        world.add_players(2);
        let mut game = Game::default();
        game.clients = vec![client(1), client(2)];
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);
        let mut loot = Loot::new(std::sync::Arc::new(LootData::load(&mut archives).unwrap()), 1);
        for dx in [0, 1] {
            loot.place(area.map_mut(), *b"gld ", (x + dx, y), global, true, Some(10)).unwrap();
        }
        assert_eq!(loot.save_inactive_items(global, 1), 2);
        let restored = loot.restore_inactive_items(area.map_mut(), global, 2);
        world.objects.push(WorldObject { guid: 71, room_link: next_room_link(), ..template.clone() });
        let first = loot.place(area.map_mut(), *b"gld ", (x + 2, y), global, true, Some(20)).unwrap();
        let second = loot.place(area.map_mut(), *b"gld ", (x + 3, y), global, true, Some(30)).unwrap();
        world.objects.push(WorldObject { guid: 72, room_link: next_room_link(), ..template });
        loot.clear_update_data();
        area.st.loot = Some(loot);

        let players = [PlayerUnit::default(), PlayerUnit::default()];
        let expected = [(2, 72), (4, second), (4, first), (2, 71), (4, restored[1]), (4, restored[0])];
        for index in 0..2 {
            on_client_room_change(&mut world, Some(&mut area), &mut game, &players, index, room).unwrap();
            assert_eq!(unit_order(&game.clients[index], false), expected);
            game.clients[index].queue = Default::default();
        }
        for index in 0..2 {
            clear_client_room(&mut world, Some(&mut area), &mut game, &players, index).unwrap();
            assert_eq!(unit_order(&game.clients[index], true), expected);
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn room_departure_keeps_placeholder_piles_in_room_order_for_each_viewer() {
        use crate::item::ground::{Loot, LootData};
        use crate::preset_resources::act1_town::moor_border::room_population::PlaceholderGold;

        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, map) = populated_world(&source, stage);
        let template = world.objects.iter().find(|o| world.rooms[o.room].level == MOOR_LEVEL).unwrap().clone();
        let room = template.room;
        let r = world.rooms[room];
        let [x, y] = [(r.origin[0] + r.size[0] / 2) * 5, (r.origin[1] + r.size[1] / 2) * 5];
        let placeholder = |guid, position| WorldObject {
            guid, position, class: 269, mode: 2, shape: world.population.object_shape(269).unwrap(),
            room_link: next_room_link(), ..template.clone()
        };
        let neighbour = *world.adjacent(room).iter().find(|&&id| id != room).unwrap();
        let origin = world.rooms[neighbour].origin.map(|v| v * 5);
        world.objects = vec![
            placeholder(71, [x, y]),
            WorldObject { room: neighbour, ..placeholder(73, origin) },
            placeholder(72, [x + 2, y]),
        ];
        world.warps.clear();
        world.clients.fill(0);
        world.add_players(2);
        let mut game = Game::default();
        game.clients = vec![client(1), client(2)];
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);
        area.st.loot = Some(Loot::new(std::sync::Arc::new(LootData::load(&mut archives).unwrap()), 1));
        // The middle placeholder scatters two piles across the room boundary.
        // GUID order differs from both creation order and room traversal order.
        world.population.placeholder_gold.clear();
        for (offset, (object, guid)) in [(71, 41), (71, 13), (73, 52), (73, 15), (72, 22), (72, 36)].into_iter().enumerate() {
            world.population.placeholder_gold.push(PlaceholderGold {
                guid, object, room, position: [x + offset as i32, y],
                seed: (17, 29), item_seed: (31, 43), item_level: 3, gold: 10,
            });
        }
        crate::world::room_gold::adopt_piles(&mut world, &mut area);
        let mut expected = vec![(2, 72), (4, 36), (4, 22), (4, 15), (4, 52), (2, 71), (4, 13), (4, 41)];
        if world.adjacent(room).iter().take_while(|&&id| id != room).any(|&id| id == neighbour) {
            expected.insert(0, (2, 73));
        } else {
            expected.push((2, 73));
        }
        let players = [PlayerUnit::default(), PlayerUnit::default()];
        for index in 0..2 {
            on_client_room_change(&mut world, Some(&mut area), &mut game, &players, index, room).unwrap();
            assert_eq!(unit_order(&game.clients[index], false), expected);
            game.clients[index].queue = Default::default();
        }
        for index in 0..2 {
            clear_client_room(&mut world, Some(&mut area), &mut game, &players, index).unwrap();
            assert_eq!(unit_order(&game.clients[index], true), expected);
            assert!(area.st.loot.as_ref().unwrap().items.iter().all(|item| !item.revealed.contains(&index)));
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn room_entry_and_departure_interleave_players_with_objects_warps_and_monsters() {
        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, map) = populated_world(&source, stage);
        let object = world.objects.iter().find(|o| world.rooms[o.room].level == MOOR_LEVEL).unwrap().clone();
        let room = object.room;
        let position = object.position;
        let object_id = object.guid;
        world.objects = vec![object];
        world.clients.fill(0);
        world.add_players(3);
        let mut game = Game::default();
        game.clients = (1..=3).map(client).collect();
        let (rules, classes) = world.roster_rules().unwrap();
        let mut area = Area::with_map(rules, classes, &game, &[], &[], world.region(), map);

        // All links are made in one frame. The first player precedes the warp and monster
        // in time, so it must follow both in the packet stream.
        let player = || PlayerUnit { room: Some(room), room_link: next_room_link(), ..PlayerUnit::default() };
        let first = player();
        world.warps = vec![WorldWarp { guid: 41, room, class: 4, position, room_link: next_room_link() }];
        let [x, y] = position;
        let spawn = SpawnSpec { guid: 42, room: room as u32, x, y, seed: (101, 202), class: None, creation_level: None };
        area.add_spawns(&game, &[spawn], 3);
        let mut players = [first, player(), player()];
        for index in [1, 2] {
            on_client_room_change(&mut world, Some(&mut area), &mut game, &players, index, room).unwrap();
        }
        let expected = [(0, 2), (1, 42), (5, 41), (0, 1), (2, object_id)];
        assert_eq!(unit_order(&game.clients[2], false), expected);
        assert_eq!(unit_order(&game.clients[1], false), [(0, 3), (1, 42), (5, 41), (0, 1), (2, object_id)]);

        // A level-change callback can add a monster after updates and before the
        // room is hidden. It heads the removal list without a prior assignment.
        area.add_spawns(&game, &[SpawnSpec { guid: 43, ..spawn }], 3);
        game.clients[2].queue = Default::default();
        players[2].room = None;
        clear_client_room(&mut world, Some(&mut area), &mut game, &players, 2).unwrap();
        assert_eq!(unit_order(&game.clients[2], true), [(1, 43), (0, 2), (1, 42), (5, 41), (0, 1), (2, object_id)]);
        assert_eq!(world.clients[room], 1);
        for index in [1, 2] {
            game.clients[index].queue = Default::default();
            area.reveal_room(&mut game, index, room as u32);
        }
        assert_eq!(unit_order(&game.clients[1], false), [(1, 43)]);
        assert_eq!(unit_order(&game.clients[2], false), [(1, 43), (1, 42)]);
    }
}
