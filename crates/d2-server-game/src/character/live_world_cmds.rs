//! Player commands for movement, skills, messages, quest interactions, hotkeys and companions.

use std::io;

use crate::egress::{frame, overhead};
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_hotkeys::HOTKEY_SLOTS};

use super::{LiveWorld, PLAYER_UNIT_TYPE, TOWN_LEVELS, live_world_approach, pmode};
use crate::{
    character::hotkeys::{HotkeyImage, Hotkeys},
    item::{
        generate::{Item, mode as item_mode},
        pickup::{Status, UNIT_ITEM, UNIT_PLAYER},
        skill_select,
        walk::drain_stamina,
    },
    monster::{
        ai::{UNIT_MONSTER, UnitId},
        live::{Area, combat::merc_load::PETTYPE_HIREABLE},
    },
    path::{PathTarget, UnitKind},
    quest::{self, Target, a2q6, session::take_requests, unit as qunit},
    world::generated::World,
};

/// Shared channeling state.
const STATE_INFERNO: u32 = 12;
/// Object target type.
const UNIT_OBJECT: u8 = 2;
/// Exclusive upper bound for unit types.
const UNIT_COUNT: u32 = 6;
/// Interaction range in subtiles.
const INTERACT_RANGE: i32 = 0x32;
/// Current stamina stat.
pub(super) const STAT_STAMINA: u32 = 10;
/// First quest outside the range players can mark complete.
const QUEST_ACT_INTRODUCED: i32 = 42;
/// Quest state that grays out the log entry.
const QUESTSTATE_BOX_GRAYED: u8 = 12;
/// Sound attached to a commanded hireling for its owner.
const SOUND_MERC_COMMAND: u16 = 15;
/// Object class for the Horadric Orifice.
const CLASS_HORADRIC_ORIFICE: i32 = 0x98;
/// Horadric Staff item code `"hst "` (`0x20747368`, little-endian).
const CODE_HORADRIC_STAFF: u32 = u32::from_le_bytes(*b"hst ");
/// Missile that delays opening the portal after staff placement.
const ORIFICE_MISSILE_ID: usize = 0x152;
/// An unassigned hotkey uses all one bits.
const UNBOUND_SKILL: u16 = u16::MAX;
const NO_ITEM_OWNER: u32 = u32::MAX;
const SAVED_LEFT_HAND: u16 = 0x8000;
/// Pathfinding widths for players and items.
const PLAYER_SIZE: i32 = 2;
const ITEM_SIZE: i32 = 1;

/// One player hotkey in the live session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LiveHotkey {
    /// Unassigned slots use 0xFFFF. Other slots carry a 15-bit skill ID.
    pub(super) skill: u16,
    /// `1` for left hand, `0` for right hand.
    pub(super) left: bool,
    /// Live owner item GUID (`u32::MAX` = `-1` for an intrinsic/non-item skill).
    pub(super) item_guid: u32,
}

impl Default for LiveHotkey {
    fn default() -> Self {
        Self { skill: UNBOUND_SKILL, left: false, item_guid: NO_ITEM_OWNER }
    }
}

/// The 16 live hotkey slots of a player in [`LiveWorld`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LiveHotkeys {
    pub(super) slots: [LiveHotkey; HOTKEY_SLOTS],
    write_on_save: bool,
}

impl Default for LiveHotkeys {
    fn default() -> Self {
        Self { slots: [LiveHotkey::default(); HOTKEY_SLOTS], write_on_save: false }
    }
}

// Header indices follow the carried list, even when the item stream writes equipped arms last.
pub(super) fn carried_guids(items: &[Item]) -> impl Iterator<Item = u32> {
    items.iter().filter(|item| item.mode != item_mode::CURSOR).map(|item| item.guid)
}

pub(super) fn hotkey_item_guid(items: &[Item], index: u16) -> u32 {
    index.checked_sub(1).and_then(|at| carried_guids(items).nth(usize::from(at))).unwrap_or(NO_ITEM_OWNER)
}

impl LiveHotkeys {
    #[cfg(test)]
    pub(super) fn from_saved_image(image: &HotkeyImage, items: Option<&[Item]>) -> Self {
        Self::from_hotkeys(&Hotkeys::from_image(image), items)
    }

    /// Decode the 16 slots against the restored inventory. Leave retained item lists untouched.
    pub(super) fn from_hotkeys(keys: &Hotkeys, items: Option<&[Item]>) -> Self {
        let mut live = Self::default();
        for (slot, (skill, left, index)) in live.slots.iter_mut().zip(keys.assignments()) {
            slot.skill = skill;
            slot.left = left;
            if let Some(items) = items && index != 0 {
                slot.item_guid = hotkey_item_guid(items, index);
                // Inventory edits can shift or remove this owner without another assignment.
                live.write_on_save = true;
            }
        }
        live
    }

    /// Resolve owners afresh for each checkpoint, using zero for intrinsic skills or missing items.
    pub(super) fn to_saved_image(&self, items: &[Item]) -> Option<HotkeyImage> {
        if !self.write_on_save {
            return None;
        }
        let mut image = [0u8; HOTKEY_SLOTS * 4];
        for (slot, chunk) in self.slots.iter().zip(image.chunks_exact_mut(4)) {
            if slot.skill == UNBOUND_SKILL {
                chunk[0..2].copy_from_slice(&UNBOUND_SKILL.to_le_bytes());
                chunk[2..4].copy_from_slice(&0u16.to_le_bytes());
            } else {
                let word = (slot.skill & 0x7fff) | if slot.left { SAVED_LEFT_HAND } else { 0 };
                let idx = if slot.item_guid == NO_ITEM_OWNER {
                    0
                } else {
                    carried_guids(items).position(|guid| guid == slot.item_guid).map_or(0, |at| (at + 1) as u16)
                };
                chunk[0..2].copy_from_slice(&word.to_le_bytes());
                chunk[2..4].copy_from_slice(&idx.to_le_bytes());
            }
        }
        Some(image)
    }
}

fn item_target((x, y): (i32, i32), room: Option<usize>) -> PathTarget {
    PathTarget {
        kind: UnitKind::Item,
        pos: [x as u16, y as u16],
        size_x: ITEM_SIZE,
        door_orientation_1: None,
        room,
        removable: None,
    }
}

/// A path already following an item still checks its distance after a pickup.
/// Equipped and belted items lose the target link. Carried items have no room.
pub(super) fn resolve_walk_target(world: &World<'_>, area: &Area, unit_type: u8, guid: u32) -> Option<PathTarget> {
    resolve_entity_target(world, area, unit_type, guid).or_else(|| {
        if unit_type != UNIT_ITEM { return None; }
        let loot = area.st.loot.as_ref()?;
        let item = loot.inventories.iter().flat_map(|inv| &inv.items).find(|item| item.guid == guid)?;
        matches!(item.mode, item_mode::CONTAINER | item_mode::CURSOR).then(|| item_target(item.pos, None))
    })
}

/// New movement commands can only target items on the ground.
pub(super) fn resolve_entity_target(world: &World<'_>, area: &Area, unit_type: u8, guid: u32) -> Option<PathTarget> {
    match unit_type {
        UNIT_PLAYER => {
            if let Some(body) = area.st.combat.corpses.iter().find(|c| c.guid == guid) {
                return Some(PathTarget {
                    kind: UnitKind::Player,
                    pos: [body.pos.0 as u16, body.pos.1 as u16],
                    size_x: PLAYER_SIZE,
                    door_orientation_1: None,
                    room: body.room.map(|r| r as usize).or_else(|| area.st.map.room_at(body.pos.0, body.pos.1)),
                    removable: None,
                });
            }
            let player = area.st.actor_by_guid(u32::from(UNIT_PLAYER), guid)?;
            Some(crate::monster::live::path_target(&area.st, player.id))
        }
        1 => {
            let unit = area.st.actor_by_guid(UNIT_MONSTER, guid)?;
            Some(crate::monster::live::path_target(&area.st, unit.id))
        }
        UNIT_OBJECT => world.object(guid).map(|obj| super::object_target(world, obj)),
        UNIT_ITEM => {
            let loot = area.st.loot.as_ref()?;
            let entry = loot.items.iter().find(|i| i.item.guid == guid && i.item.mode == item_mode::GROUND)?;
            let pos = entry.item.pos;
            let room = entry.room.map(|r| r as usize).or_else(|| area.st.map.room_at(pos.0, pos.1));
            Some(item_target(pos, room))
        }
        _ => None,
    }
}

/// Find the target room to choose the movement packet visible to each observer.
pub(super) fn entity_target_room(world: &World<'_>, area: &Area, game: &frame::Game, unit_type: u8, guid: u32) -> Option<u32> {
    match unit_type {
        UNIT_PLAYER => {
            if let Some(body) = area.st.combat.corpses.iter().find(|c| c.guid == guid) {
                return body.room;
            }
            let player = area.st.actor_by_guid(u32::from(UNIT_PLAYER), guid)?;
            // A preceding walker can cross a room before the area synchronizes all players.
            player.client.and_then(|client| game.clients[client].unit_room).or(player.room)
        }
        1 => area.st.actor_by_guid(UNIT_MONSTER, guid)?.room,
        UNIT_OBJECT => world.object(guid).map(|o| world.global_room(o.room) as u32),
        UNIT_ITEM => area
            .st
            .loot
            .as_ref()?
            .items
            .iter()
            .find(|i| i.item.guid == guid && i.item.mode == item_mode::GROUND)?
            .room,
        _ => None,
    }
}

/// Decode a unit type byte for pathfinding.
pub(super) fn unit_kind(unit_type: u8) -> UnitKind {
    match unit_type {
        UNIT_PLAYER => UnitKind::Player,
        1 => UnitKind::Monster,
        UNIT_OBJECT => UnitKind::Object,
        UNIT_ITEM => UnitKind::Item,
        _ => UnitKind::Object,
    }
}

/// Drain stamina outside town. Return false at zero to switch the runner to walking.
pub(super) fn drain_walker_stamina(
    world: &World<'_>,
    area: &mut Area,
    game: &mut frame::Game,
    index: usize,
    room: Option<usize>,
) -> bool {
    // Use the room at the player's position. Fall back to the path room only if that lookup fails.
    let position = game.clients.get(index).and_then(|c| c.unit).map(|u| [u.position.0 as i32, u.position.1 as i32]);
    let local = position.and_then(|at| world.room_at(at)).or_else(|| room.and_then(|room| world.local_room(room)));
    if local.is_some_and(|local| TOWN_LEVELS.contains(&world.rooms[local].level)) {
        return true;
    }
    let Some(unit_id) = area.st.units.iter().position(|u| u.client == Some(index)) else {
        return true;
    };
    let class_id = area.st.units[unit_id].class_id;
    let Some(loot) = area.st.loot.as_ref() else { return true };
    let Some(movement) = loot.data.class_movement(class_id) else { return true };
    let (torso_speed, drain_pct) = loot.torso_speed_and_drain_pct(index);
    let mut stamina = game
        .clients
        .get(index)
        .and_then(|c| c.unit)
        .map_or_else(|| area.st.units[unit_id].stat(STAT_STAMINA), |u| u.stamina);
    let remaining = drain_stamina(&mut stamina, movement.run_drain, torso_speed, drain_pct);
    area.st.units[unit_id].set(STAT_STAMINA, stamina);
    if let Some(vitals) = game.clients[index].unit.as_mut() {
        vitals.stamina = stamina;
    }
    remaining
}

/// Read current stamina.
pub(super) fn player_stamina(area: &Area, game: &frame::Game, index: usize) -> i32 {
    if let Some(vitals) = game.clients.get(index).and_then(|c| c.unit) {
        return vitals.stamina;
    }
    if let Some(unit) = area.st.units.iter().find(|u| u.client == Some(index)) {
        return unit.stat(STAT_STAMINA);
    }
    0
}

/// Check range by the larger of the two coordinate differences.
fn coords_in_range(player_pos: [i32; 2], target_pos: [i32; 2], range: i32) -> bool {
    (player_pos[0].wrapping_sub(target_pos[0])).abs() <= range
        && (player_pos[1].wrapping_sub(target_pos[1])).abs() <= range
}

/// Encode the seven-byte item acknowledgment (0x58).
fn send_0x58_item_accept(guid: u32, ui_type: u8, ui_state: u8) -> Vec<u8> {
    ServerMessage::UnitActionResult(s2c::UnitActionResult { unit_id: guid as i32, action: ui_type, success: ui_state }).encode()
}

impl LiveWorld {
    /// The Classic ending forcibly closes the current target without dispatching a voluntary
    /// NPC goodbye. A missing target still gets a stop, but has no close handler to run.
    pub(super) fn cancel_quest_interaction(&mut self, client: usize) {
        if self.slots.get(client).is_none_or(Option::is_none) {
            return;
        }
        let target = self.interaction_target(client);
        let act = self.client_act(client);
        let stop = match target {
            Some((qunit::MONSTER, guid)) if self.area.npc_view(guid).is_some() => {
                if let Some(q) = self.area.quests_mut() {
                    q.sessions.retain(|&s| s != (guid, client));
                    q.moved_sessions.retain(|&s| s != (guid, client));
                    q.trade_sessions.retain(|&s| s != (guid, client));
                }
                target
            }
            Some((UNIT_OBJECT, guid)) => {
                if let Some(class) = self.act_slot(act).world.object(guid).map(|object| object.class) {
                    // Closing an obelisk also dismisses the gem panel. The orifice only resets.
                    let obelisk = matches!(class, 0x50 | 0x5a);
                    if obelisk {
                        self.game.clients[client].queue_packet(&send_0x58_item_accept(guid, 1, 0));
                    }
                    let world = &mut self.act_slot_mut(act).world;
                    if obelisk || class == CLASS_HORADRIC_ORIFICE {
                        world.change_object_mode(guid, 0);
                    }
                    world.clear_interact_info(client);
                    target
                } else {
                    None
                }
            }
            // Trade button 6 has no action for a live partner and sends no stop.
            Some((UNIT_PLAYER, guid)) if self.area.st.units.iter().any(|u| {
                u.kind == u32::from(UNIT_PLAYER) && u.guid == guid && !self.area.st.combat.summon.freed.contains(&u.id)
            }) => return,
            Some((UNIT_ITEM, guid)) => {
                let code = self.area.st.loot.as_ref().and_then(|loot| {
                    loot.inventories.iter().flat_map(|inv| &inv.items)
                        .chain(loot.items.iter().map(|entry| &entry.item))
                        .find(|item| item.guid == guid)
                        .map(|item| item.code)
                });
                match code {
                    Some(quest::a2q2::CUBE) => {
                        self.cube_close(client);
                        target
                    }
                    Some(_) => return,
                    None => None,
                }
            }
            _ => None,
        };
        if let Some((unit_type, guid)) = stop {
            if let Some(inv) = self.area.st.loot.as_mut().and_then(|loot| loot.inventories.iter_mut().find(|i| i.client == client))
                && inv.interact == stop
            {
                inv.interact = None;
            }
            if let Some(q) = self.area.quests_mut()
                && let Some(p) = q.player_by_client(client)
                && q.players[p].interacting == Some(quest::UnitRef { unit_type, guid })
            {
                q.players[p].interacting = None;
            }
        }
        let (unit_type, unit_id) = stop.unwrap_or((UNIT_COUNT as u8, 0));
        let packet = ServerMessage::InteractionTarget(s2c::InteractionTarget { unit_type, unit_id, pad_06: 0 });
        self.game.clients[client].queue_packet(&packet.encode());
    }

    /// Set cutscene status consistently across the player slot, quest state and inventory.
    pub(super) fn is_cutscene_pending(&self, index: usize) -> bool {
        let slot_flag = self.slots.get(index).and_then(Option::as_ref).is_some_and(|s| s.cutscene_pending);
        let quest_flag = self
            .area
            .quests()
            .and_then(|q| q.player_by_client(index).map(|p| q.players[p].cutscene_pending))
            .unwrap_or(false);
        slot_flag || quest_flag
    }

    /// Propagate quest cutscene changes immediately so trade and item movement checks see them.
    pub(super) fn sync_cutscene_flags(&mut self) {
        for index in 0..self.slots.len() {
            let pending = self.is_cutscene_pending(index);
            if let Some(slot) = self.slots[index].as_mut() {
                slot.cutscene_pending = pending;
            }
            if let Some(loot) = self.area.st.loot.as_mut()
                && let Some(inv) = loot.inventories.iter_mut().find(|i| i.client == index)
            {
                inv.cutscene_pending = pending;
            }
        }
    }

    /// An active interaction, cursor item or pending cutscene makes the player busy.
    pub(super) fn is_trade_busy(&self, index: usize) -> bool {
        let inv_busy = self
            .area
            .st
            .loot
            .as_ref()
            .and_then(|loot| loot.inventories.iter().find(|i| i.client == index))
            .is_some_and(|i| i.interact.is_some() || i.hand_item().is_some());
        let act = self.client_act(index);
        let world_interact = self.act_slot(act).world.interact.get(index).copied().flatten().is_some();
        inv_busy || world_interact || self.is_cutscene_pending(index)
    }

    /// Walk (0x02) or run (0x04) toward a unit without interacting on arrival.
    pub(super) fn walk_or_run_to_entity(&mut self, index: usize, mode: u32, packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let unit_type = u32::from_le_bytes(packet[1..5].try_into().expect("9 bytes"));
        let guid = u32::from_le_bytes(packet[5..9].try_into().expect("9 bytes"));
        if unit_type >= UNIT_COUNT {
            return Status::BadData;
        }
        let unit_type = unit_type as u8;
        let Some(slot) = self.slots.get(index).and_then(Option::as_ref) else {
            return Status::BadTarget;
        };
        let player_pos = slot.walker.path.subtile().map(i32::from);
        let act = self.client_act(index);
        // Require a target in the same act within 50 subtiles on each axis.
        let Some(target) = resolve_entity_target(&self.act_slot(act).world, &self.area, unit_type, guid) else {
            return Status::BadTarget;
        };
        if let Some(target_room) = target.room
            && !self.area.st.map.room_acts.is_empty()
            && self.area.st.map.room_act(target_room) != act
        {
            return Status::BadTarget;
        }
        let target_pos = [i32::from(target.pos[0]), i32::from(target.pos[1])];
        if !coords_in_range(player_pos, target_pos, INTERACT_RANGE) {
            return Status::BadTarget;
        }
        let Some(slot) = self.slots[index].as_mut() else {
            return Status::BadTarget;
        };
        if self.area.player_mode_mut(index).is_none() || !self.area.player_move_gate(index, mode) {
            return Status::Ok;
        }
        live_world_approach::start_entity(&mut slot.walker, &mut self.area, &mut self.game, index, mode, (unit_type, guid), target);
        Status::Ok
    }

    /// Stop channeling Inferno, Arctic Blast, Blade Fury or Whirlwind by clearing their shared
    /// state.
    pub(super) fn cancel_channeled_skill(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 1 {
            return Status::BadParams;
        }
        if let Some(unit) = self.area.st.units.iter_mut().find(|u| u.client == Some(index)) {
            unit.states.set(&self.area.st.rules.states, STATE_INFERNO, false);
        }
        Status::Ok
    }

    /// Show text to nearby unmuted clients (0x26 type 5). Clear it with 0x76 after `min(len, 0xFE)
    /// * 8 + 0x7D` frames.
    pub(super) fn overhead_message(&mut self, index: usize, packet: &[u8]) -> overhead::OverheadStatus {
        overhead::overhead_message(&mut self.game, index, packet)
    }

    /// Accept a one-byte acknowledgment only for a pending cutscene.
    pub(super) fn cutscene_over(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 1 {
            return Status::BadParams;
        }
        if !self.is_cutscene_pending(index) {
            return Status::BadData;
        }
        if let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut) {
            slot.cutscene_pending = false;
        }
        if let Some(quests) = self.area.quests_mut()
            && let Some(player) = quests.player_by_client(index)
        {
            quests.players[player].cutscene_pending = false;
        }
        if let Some(loot) = self.area.st.loot.as_mut()
            && let Some(inv) = loot.inventories.iter_mut().find(|i| i.client == index)
        {
            inv.cutscene_pending = false;
        }
        Status::Ok
    }

    /// Validate the three-byte request and NPC row before clearing its bit in the second
    /// introduction bank for this difficulty.
    pub(super) fn reset_npc_intro_flag(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 3 {
            return Status::BadParams;
        }
        let npc_id = i32::from(u16::from_le_bytes([packet[1], packet[2]]));
        let monstats_count = self
            .area
            .st
            .combat
            .rules
            .as_ref()
            .map_or(0, |r| r.summon.monstats_count);
        if monstats_count > 0 && npc_id >= monstats_count {
            return Status::BadData;
        }
        let bit = quest::spoken_bit(npc_id);
        if let Some(quests) = self.area.quests_mut()
            && let Some(player) = quests.player_by_client(index)
        {
            quests.players[player].intro2 &= !(1u64 << bit);
        }
        Status::Ok
    }

    /// For a three-byte request with quest ID below 42, gray out the quest in the current
    /// difficulty.
    pub(super) fn mark_quest_done(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 3 {
            return Status::BadParams;
        }
        let quest_id = i32::from(u16::from_le_bytes([packet[1], packet[2]]));
        if quest_id >= QUEST_ACT_INTRODUCED {
            return Status::BadData;
        }
        if let Some(quests) = self.area.quests_mut()
            && let Some(player) = quests.player_by_client(index)
        {
            quests.qset(player, quest_id as u8, QUESTSTATE_BOX_GRAYED);
        }
        Status::Ok
    }

    /// Accept 0x42 and 0x43 without changing state.
    pub(super) fn staff_in_orifice_noop(&mut self, _index: usize, _packet: &[u8]) -> Status {
        Status::Ok
    }

    /// Handle placement or cancellation of the Horadric Staff (0x44).
    pub(super) fn staff_in_orifice(&mut self, index: usize, packet: &[u8]) -> io::Result<Status> {
        if packet.len() != 0x11 {
            return Ok(Status::BadParams);
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("17 bytes"));
        let object_guid = word(5);
        let staff_guid = word(9);
        let param = i16::from_le_bytes([packet[13], packet[14]]);
        // Reject placement while busy with trade.
        if self.is_trade_busy(index) {
            let trading_player = self
                .area
                .st
                .loot
                .as_ref()
                .and_then(|loot| loot.inventories.iter().find(|i| i.client == index))
                .and_then(|i| i.interact)
                .is_some_and(|(kind, _)| kind == UNIT_PLAYER);
            if trading_player {
                return Ok(Status::BadParams);
            }
        }
        // Require the object to be within 50 subtiles.
        let Some(slot) = self.slots.get(index).and_then(Option::as_ref) else {
            return Ok(Status::BadTarget);
        };
        let act = self.client_act(index);
        let player_pos = slot.walker.path.subtile().map(i32::from);
        let Some(object) = self.act_slot(act).world.object(object_guid).cloned() else {
            return Ok(Status::BadTarget);
        };
        if !coords_in_range(player_pos, object.position, INTERACT_RANGE) {
            return Ok(Status::BadTarget);
        }
        match param {
            2 => {}
            3 => {
                // Verify that the requested staff is on the cursor.
                let on_cursor = self
                    .area
                    .st
                    .loot
                    .as_ref()
                    .and_then(|loot| loot.inventories.iter().find(|i| i.client == index))
                    .and_then(|inv| inv.hand_item().map(|pos| inv.items[pos].guid))
                    == Some(staff_guid);
                if !on_cursor {
                    return Ok(Status::BadTarget);
                }
            }
            _ => return Ok(Status::BadData),
        }

        // Apply the requested action to the object.
        match param {
            2 => {
                // Closing the panel sends 0x58 type 1, resets the object and ends the interaction.
                self.game.clients[index].queue_packet(&send_0x58_item_accept(object_guid, 1, 0));
                self.act_slot_mut(act).world.change_object_mode(object_guid, 0);
                self.clear_object_interact(index);
                let world = &mut self.acts[usize::from(act)].as_mut().expect("loaded act").world;
                crate::world::host::flush_object_updates(world, &mut self.game);
                Ok(Status::Ok)
            }
            3 => {
                let item_code = self
                    .area
                    .st
                    .loot
                    .as_ref()
                    .and_then(|loot| loot.inventories.iter().find(|i| i.client == index))
                    .and_then(|inv| inv.items.iter().find(|it| it.guid == staff_guid))
                    .map(|it| it.code);
                if object.class == CLASS_HORADRIC_ORIFICE {
                    if item_code == Some(CODE_HORADRIC_STAFF) {
                        self.clear_object_interact(index);
                        self.game.clients[index].queue_packet(&send_0x58_item_accept(object_guid, 5, 1));
                        let global_room = self.act_slot(act).world.global_room(object.room) as u32;
                        self.act_slot_mut(act).world.change_object_mode(object_guid, 1);
                        self.act_slot_mut(act).world.change_object_mode(object_guid, 2);
                        let missile_range = self
                            .area
                            .st
                            .combat
                            .rules
                            .as_ref()
                            .and_then(|r| r.missile_base_range(ORIFICE_MISSILE_ID))
                            .unwrap_or(0);
                        let orifice = Target {
                            guid: object.guid,
                            class: object.class,
                            unit_type: qunit::OBJECT,
                            room: Some(global_room),
                            mode: 2,
                            x: object.position[0],
                            y: object.position[1],
                        };
                        let mut requests = Vec::new();
                        let mut notices = Vec::new();
                        let st = &mut self.area.st;
                        if let Some(quests) = st.quests.as_deref_mut()
                            && let Some(player) = quests.player_by_client(index)
                        {
                            crate::monster::live::quest_hooks::sync_quest_trades(quests, st.loot.as_ref(), &st.units);
                            for (to, pkt) in quests.drain() {
                                if let Some(c) = self.game.clients.get_mut(to) {
                                    c.queue_packet(&pkt);
                                }
                            }
                            a2q6::on_staff_used_in_orifice(quests, player, orifice, missile_range);
                            notices = quests.drain();
                            requests = take_requests(quests);
                        }
                        // The staff and eligible party members' pieces leave their inventories
                        // before the new quest records and event 3 reach the clients.
                        self.apply_quest_requests(requests)?;
                        for (to, pkt) in notices {
                            if let Some(c) = self.game.clients.get_mut(to) {
                                c.queue_packet(&pkt);
                            }
                        }
                        let world = &mut self.acts[usize::from(act)].as_mut().expect("loaded act").world;
                        crate::world::host::flush_object_updates(world, &mut self.game);
                    } else {
                        self.game.clients[index].queue_packet(&send_0x58_item_accept(object_guid, 4, 0));
                    }
                } else if let Some(class_id) = self.remove_cursor_item_by_guid(index, staff_guid) {
                    self.clear_object_interact(index);
                    let success = self.apply_obelisk_effect(index, class_id);
                    self.game.clients[index].queue_packet(&send_0x58_item_accept(object_guid, 5, u8::from(success)));
                    let frame = self.game.frame;
                    let world = &mut self.acts[usize::from(act)].as_mut().expect("loaded act").world;
                    if success {
                        let delay = ((object.shape.frame_cnt[1] >> 8) as u32).wrapping_add(1);
                        world.change_object_mode(object_guid, 1);
                        world.set_object_event(object_guid, 1, frame.wrapping_add(delay));
                    } else {
                        world.change_object_mode(object_guid, 0);
                    }
                    crate::world::host::flush_object_updates(world, &mut self.game);
                } else {
                    self.game.clients[index].queue_packet(&send_0x58_item_accept(object_guid, 4, 0));
                }
                Ok(Status::Ok)
            }
            _ => Ok(Status::BadData),
        }
    }

    /// Clear the interaction in both the world and inventory.
    fn clear_object_interact(&mut self, index: usize) {
        let act = self.client_act(index);
        if let Some(slot) = self.act_slot_mut(act).world.interact.get_mut(index) {
            *slot = None;
        }
        if let Some(loot) = self.area.st.loot.as_mut()
            && let Some(inv) = loot.inventories.iter_mut().find(|i| i.client == index)
            && inv.interact.is_some_and(|(kind, _)| kind == UNIT_OBJECT)
        {
            inv.interact = None;
        }
    }

    /// Clear the cursor and retain the consumed item's class for its effect.
    fn remove_cursor_item_by_guid(&mut self, index: usize, guid: u32) -> Option<i32> {
        let loot = self.area.st.loot.as_mut()?;
        let removed = {
            let inv = loot.inventory(index);
            let pos = inv.hand_item().filter(|&i| inv.items[i].guid == guid)?;
            let item = inv.items.remove(pos);
            inv.updates.retain(|&(g, _)| g != guid);
            item
        };
        let class_id = removed.class_id;
        loot.cancel_item_replenish(&removed);
        let client = &mut self.game.clients[index];
        let clear = s2c::ClearCursor { unit_type: PLAYER_UNIT_TYPE, unit_id: client.guid };
        client.queue_packet(&ServerMessage::ClearCursor(clear).encode());
        Some(class_id)
    }

    /// Remove the quest item from the player's inventory.
    pub(super) fn remove_quest_item_by_code(&mut self, client: usize, code: u32) {
        self.area.remove_quest_item(&mut self.game, client, code);
    }

    /// Update one of the 16 saved hotkeys for a learned, intrinsic or item-granted skill.
    pub(super) fn set_hotkey(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let raw = u32::from_le_bytes(packet[1..5].try_into().expect("9 bytes"));
        let item_guid = u32::from_le_bytes(packet[5..9].try_into().expect("9 bytes"));
        let slot_idx = (raw >> 16) as usize;
        if slot_idx >= HOTKEY_SLOTS {
            return Status::BadParams;
        }
        let left = ((raw >> 15) & 1) != 0;
        let raw_skill = (raw & 0x7fff) as i32;
        let skills_count = self
            .area
            .st
            .loot
            .as_ref()
            .map_or(0, |l| l.data.skill_rules.len() as i32);
        let stored_skill = if raw_skill > skills_count {
            UNBOUND_SKILL
        } else {
            if raw_skill < 0 || raw_skill >= skills_count {
                return Status::BadParams;
            }
            let Some(player_unit) = self.area.st.units.iter().position(|u| u.client == Some(index)) else {
                return Status::BadParams;
            };
            // Skill lookup by owner requires an inventory.
            if let Some(loot) = self.area.st.loot.as_mut() {
                loot.inventory(index);
            }
            if skill_select::skill_level(&self.area.st, player_unit as UnitId, raw_skill, item_guid).is_none() {
                return Status::BadParams;
            }
            raw_skill as u16
        };
        let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut) else {
            return Status::BadParams;
        };
        slot.hotkeys.slots[slot_idx] = LiveHotkey {
            skill: stored_skill,
            left,
            item_guid: if stored_skill == UNBOUND_SKILL { NO_ITEM_OWNER } else { item_guid },
        };
        slot.hotkeys.write_on_save = true;
        Status::Ok
    }

    /// Start running from Walk with stamina. TownWalk ignores the toggle.
    pub(super) fn start_running(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 1 {
            return Status::BadParams;
        }
        if let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut)
            && slot.walker.moving == Some(pmode::WALK)
            && player_stamina(&self.area, &self.game, index) != 0
        {
            let velocity = super::start_movement_velocity(&mut self.area, index, pmode::RUN);
            slot.walker.set_motion(&mut self.area, &mut self.game, index, pmode::RUN, velocity);
            frame::link_unit(&mut self.game, index);
        }
        Status::Ok
    }

    /// Stop running selects Walk directly, even on a path through town.
    pub(super) fn stop_running(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 1 {
            return Status::BadParams;
        }
        if let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut)
            && slot.walker.moving == Some(pmode::RUN)
        {
            let velocity = super::start_movement_velocity(&mut self.area, index, pmode::WALK);
            slot.walker.set_motion(&mut self.area, &mut self.game, index, pmode::WALK, velocity);
            frame::link_unit(&mut self.game, index);
        }
        Status::Ok
    }

    /// Validate a 13-byte command, its 50-subtile range and hireling ownership. Replace the
    /// hireling's queued commands with movement to the supplied coordinates and play sound 15 for
    /// the owner.
    pub(super) fn command_mercenary(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 0x0d {
            return Status::BadParams;
        }
        let merc_guid = u32::from_le_bytes(packet[1..5].try_into().expect("13 bytes"));
        let x = u16::from_le_bytes([packet[5], packet[6]]);
        let y = u16::from_le_bytes([packet[9], packet[10]]);
        let Some(slot) = self.slots.get(index).and_then(Option::as_ref) else {
            return Status::BadTarget;
        };
        let player_pos = slot.walker.path.subtile().map(i32::from);
        if !coords_in_range(player_pos, [i32::from(x), i32::from(y)], INTERACT_RANGE) {
            return Status::BadTarget;
        }
        // Require this player's own hireling.
        let Some(player_unit) = self.area.st.units.iter().position(|u| u.client == Some(index)) else {
            return Status::Ok;
        };
        let owned_merc_guid = self
            .area
            .st
            .combat
            .summon
            .pets
            .get(&(player_unit as UnitId))
            .and_then(|lists| lists.get(PETTYPE_HIREABLE as usize))
            .and_then(|l| l.pets.first().copied());
        if owned_merc_guid != Some(merc_guid) {
            // An unavailable hireling leaves the command without effect.
            return Status::Ok;
        }
        let Some(merc_id) = self
            .area
            .st
            .units
            .iter()
            .position(|u| u.kind == UNIT_MONSTER && u.guid == merc_guid)
        else {
            return Status::Ok;
        };
        // Replace pending AI commands with movement to (x, y).
        self.area
            .st
            .ai
            .replace_cmd(merc_id as UnitId, [0x0d, i32::from(x), i32::from(y), 0, 0]);
        // Play the hireling's acknowledgment for its owner.
        let mut sound_pkt = vec![0x2C, UNIT_MONSTER as u8];
        sound_pkt.extend_from_slice(&merc_guid.to_le_bytes());
        sound_pkt.extend_from_slice(&SOUND_MERC_COMMAND.to_le_bytes());
        self.game.clients[index].queue_packet(&sound_pkt);
        Status::Ok
    }

    /// A 17-byte command can redirect an interactive NPC within 50 subtiles. Stop movement and
    /// schedule the next decision one frame later with arguments 0x28, Y (offset 9) and X (offset
    /// 13).
    pub(super) fn command_npc(&mut self, index: usize, packet: &[u8]) -> Status {
        if packet.len() != 0x11 {
            return Status::BadParams;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("17 bytes"));
        let unit_type = word(1);
        let unit_guid = word(5);
        let target_y = word(9) as i32;
        let target_x = word(13) as i32;
        if unit_type >= UNIT_COUNT {
            return Status::BadData;
        }
        if unit_type != UNIT_MONSTER {
            return Status::BadTarget;
        }
        let Some(player_unit) = self.area.st.units.iter().position(|u| u.client == Some(index)) else {
            return Status::BadTarget;
        };
        let Some(npc_unit) = self
            .area
            .st
            .units
            .iter()
            .position(|u| u.kind == UNIT_MONSTER && u.guid == unit_guid)
        else {
            return Status::BadTarget;
        };
        let p_pos = self.area.st.units[player_unit].pos;
        let n_pos = self.area.st.units[npc_unit].pos;
        let p_size = PLAYER_SIZE;
        let n_size = i32::from(self.area.st.class_rules(npc_unit as UnitId).class.size_x);
        let dist = ((p_pos.0 - n_pos.0).abs().max((p_pos.1 - n_pos.1).abs()) - (p_size + n_size) / 2).max(0);
        if dist > INTERACT_RANGE {
            return Status::BadTarget;
        }
        // MonStats bits 8 and 9 must both be set before rescheduling the NPC.
        if !self.area.command_npc_unit(npc_unit as UnitId, 0x28, target_y, target_x) {
            return Status::BadTarget;
        }
        Status::Ok
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use d2_save::save_header::SavedHireling;
    use crate::{
        egress::{
            frame::{Client, STATE_IN_GAME},
            vitals::PlayerVitals,
        },
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };
    use d2_gs::d2gs_messages::ServerMessage;

    use super::*;
    use crate::{
        character::{
            live_world::{CastPacket, LivePlayer, itemtail_tests::messages, pmode},
            save_file::NpcIntroBanks,
        },
        item::{generate, pickup::Status},
        path::DynamicPath,
        quest::{Request, code, spoken_bit},
        seed::Seed,
    };

    fn test_item(guid: u32, class_id: i32, item_code: u32, mode: u8) -> generate::Item {
        generate::Item {
            guid,
            class_id,
            code: item_code,
            item_type: 0,
            quality: 2,
            file_index: 0,
            item_level: 1,
            version: 101,
            flags: 0x10,
            mode,
            page: 0,
            previous_page: 0,
            body_loc: 0,
            pos: (0, 0),
            seed: Seed::from_words(1, 2),
            item_seed: Seed::from_words(1, 2),
            init_seed: 1,
            mod_seed: 2,
            stats: BTreeMap::new(),
            variant: 0,
            prefixes: [0; 3],
            suffixes: [0; 3],
            rare_prefix: 0,
            rare_suffix: 0,
            auto_magic: 0,
            mods: Vec::new(),
            action_stamp: 0,
            unported: Vec::new(),
            socketed: Vec::new(),
            native: None,
            named: generate::Named::default(),
        }
    }

    #[test]
    fn live_hotkeys_roundtrip_saved_image_and_item_indices() {
        let mut raw = [0u8; HOTKEY_SLOTS * 4];
        for slot in raw.chunks_exact_mut(4) {
            slot[0..2].copy_from_slice(&0xffffu16.to_le_bytes());
        }
        // Slot 0: left-hand intrinsic skill 36 (Fire Bolt).
        raw[0..2].copy_from_slice(&(36u16 | 0x8000).to_le_bytes());
        // Slot 2: right-hand skill 54 (Teleport) owned by 1-based item index 2.
        raw[8..10].copy_from_slice(&54u16.to_le_bytes());
        raw[10..12].copy_from_slice(&2u16.to_le_bytes());
        let saved: HotkeyImage = raw;
        let items = [101, 202, 303].map(|guid| test_item(guid, 0, 0, item_mode::CONTAINER));
        let mut live = LiveHotkeys::from_saved_image(&saved, Some(&items));
        assert_eq!(live.slots[0], LiveHotkey { skill: 36, left: true, item_guid: u32::MAX });
        assert_eq!(live.slots[2], LiveHotkey { skill: 54, left: false, item_guid: 202 });
        assert_eq!(live.slots[1], LiveHotkey::default());
        // Rebind slot 1 to right-hand skill 40 intrinsic, unbind slot 0.
        live.slots[0] = LiveHotkey::default();
        live.slots[1] = LiveHotkey { skill: 40, left: false, item_guid: u32::MAX };
        let rebuilt = live.to_saved_image(&items).unwrap();
        assert_eq!(u16::from_le_bytes(rebuilt[0..2].try_into().unwrap()), 0xffff);
        assert_eq!(u16::from_le_bytes(rebuilt[4..6].try_into().unwrap()), 40);
        assert_eq!(u16::from_le_bytes(rebuilt[6..8].try_into().unwrap()), 0);
        assert_eq!(u16::from_le_bytes(rebuilt[8..10].try_into().unwrap()), 54);
        assert_eq!(u16::from_le_bytes(rebuilt[10..12].try_into().unwrap()), 2);
    }

    #[test]
    fn native_hotkeys_keep_wide_ids_while_item_owners_move() {
        let mut image = [0; 64];
        image[..12].copy_from_slice(&[36, 0xb0, 2, 0, 36, 0x80, 1, 0, 0xff, 0xff, 0, 0]);
        let keys = Hotkeys::from_native_image(&image);
        let mut items = [101, 202].map(|guid| test_item(guid, 0, 0, item_mode::CONTAINER));
        let live = LiveHotkeys::from_hotkeys(&keys, Some(&items));
        let rows: Vec<_> = keys.bootstrap_messages_with(420, |i| Some(hotkey_item_guid(&items, i))).collect();
        assert!(matches!(&rows[0], ServerMessage::SkillHotkey(key)
            if (key.slot, key.skill, key.hand, key.item_id) == (1, 36, 8, 101)));
        assert_eq!(live.to_saved_image(&items), Some(image));
        items.reverse();
        assert_eq!(&live.to_saved_image(&items).unwrap()[..12], &[36, 0xb0, 1, 0, 36, 0x80, 2, 0, 0xff, 0xff, 0, 0]);
    }

    #[test]
    fn loaded_hotkeys_follow_moved_and_removed_owners_without_rebinding() {
        let mut image = [0; HOTKEY_SLOTS * 4];
        image[..12].copy_from_slice(&[54, 0x80, 2, 0, 36, 0, 1, 0, 40, 0, 0, 0]);
        let mut items = [101, 202, 303].map(|guid| test_item(guid, 0, 0, item_mode::CONTAINER));
        let live = LiveHotkeys::from_saved_image(&image, Some(&items));
        assert_eq!(live.to_saved_image(&items), Some(image));

        // Both old indices remain in range, but neither still identifies its original owner.
        items.swap(0, 1);
        items[1].guid = 404;
        let saved = live.to_saved_image(&items).unwrap();
        assert_eq!(&saved[..12], &[54, 0x80, 1, 0, 36, 0, 0, 0, 40, 0, 0, 0]);
        let restored = [502, 504, 503].map(|guid| test_item(guid, 0, 0, item_mode::CONTAINER));
        let reloaded = LiveHotkeys::from_saved_image(&saved, Some(&restored));
        assert_eq!(reloaded.slots[0], LiveHotkey { skill: 54, left: true, item_guid: 502 });
        assert_eq!(reloaded.slots[1], LiveHotkey { skill: 36, left: false, item_guid: NO_ITEM_OWNER });

        // A later checkpoint must resolve the original GUID again.
        items.swap(0, 2);
        assert_eq!(&live.to_saved_image(&items).unwrap()[..4], &[54, 0x80, 3, 0]);
    }

    #[test]
    fn hotkey_indices_count_carried_items_only_and_preserve_unloaded_inventory() {
        let mut image = [0; HOTKEY_SLOTS * 4];
        image[..12].copy_from_slice(&[54, 0, 1, 0, 36, 0x80, 2, 0, 40, 0, 3, 0]);
        let mut items = [
            test_item(101, 0, 0, item_mode::CURSOR),
            test_item(202, 0, 0, item_mode::EQUIPMENT),
            test_item(303, 0, 0, item_mode::CONTAINER),
        ];
        items[1].body_loc = crate::item::equip::body::RIGHT_ARM;
        let live = LiveHotkeys::from_saved_image(&image, Some(&items));
        assert_eq!(live.slots[0].item_guid, 202);
        assert_eq!(live.slots[1].item_guid, 303);
        assert_eq!(live.slots[2].item_guid, NO_ITEM_OWNER);
        assert_eq!(&live.to_saved_image(&items).unwrap()[..12], &[54, 0, 1, 0, 36, 0x80, 2, 0, 40, 0, 0, 0]);
        items[0].mode = item_mode::CONTAINER;
        items[1].mode = item_mode::CURSOR;
        assert_eq!(&live.to_saved_image(&items).unwrap()[..4], &[54, 0, 0, 0]);

        let retained = LiveHotkeys::from_saved_image(&image, None);
        assert_eq!(retained.to_saved_image(&[]), None);
        let empty = LiveHotkeys::from_saved_image(&image, Some(&[]));
        assert_eq!(&empty.to_saved_image(&items).unwrap()[..12], &[54, 0, 0, 0, 36, 0x80, 0, 0, 40, 0, 0, 0]);
    }

    /// Exercise player commands in one world, including movement, channeling, overhead messages,
    /// staff placement, quest and cutscene flags, hotkeys, companions and open-host saves.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn live_world_remaining_player_commands_match_expected_results() {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let make_player = |guid: u32, class: u8, intro2: u64, with_merc: bool| {
            let client = Client {
                guid,
                class,
                level: 10,
                unit: Some(PlayerVitals {
                    hitpoints: 200 << 8,
                    max_life: 200 << 8,
                    mana: 100 << 8,
                    max_mana: 100 << 8,
                    stamina: 90 << 8,
                    max_stamina: 90 << 8,
                    ..PlayerVitals::default()
                }),
                party_id: crate::egress::frame::NO_PARTY,
                ..Client::default()
            };
            let player = LivePlayer {
                native_items: None,
                client: client.clone(),
                strength: 40,
                dexterity: 25,
                vitality: 25,
                energy: 35,
                armor_class: 5,
                stat_points: 0,
                new_skills: 0,
                gold_bank: 0,
                saved_stats: Vec::new(),
                spoken: 0,
                intro2,
                items: None,
                gold: 100,
                expansion: true,
                difficulty: 0,
                ladder: false,
                quest_record: [0; 48],
                hireling: with_merc.then_some(SavedHireling {
                    dead: false,
                    seed: 0x1234,
                    name_index: 3,
                    hireling_id: 1,
                    experience: 5000,
                }),
                act: 0,
                skills: vec![(36, 5), (40, 3), (41, 3)],
                golem: None,
                hands: None,
                hotkeys: None,
                hireling_items: Vec::new(),
                waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
                created: false,
                corpse: None,
            };
            (client, player)
        };

        let akara_bit = 1u64 << spoken_bit(0x94);
        let kashya_bit = 1u64 << spoken_bit(0x9b);
        let (alpha_client, alpha_player) = make_player(1, 1, akara_bit | kashya_bit, true);
        let (beta_client, beta_player) = make_player(2, 3, 0, false);

        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &alpha_player, 1).unwrap();
        let p1 = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        let p2 = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
        let skills_boot: Vec<ServerMessage> = Vec::new();
        world.admit(p1, alpha_client, &alpha_player, &skills_boot, None, &|_, _, _| Ok(())).unwrap();
        world.admit(p2, beta_client, &beta_player, &[], None, &|_, _, _| Ok(())).unwrap();
        {
            let p1_unit = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
            let learned = world.area.st.combat.skill_levels.entry(p1_unit).or_default();
            learned.insert(36, 5);
            learned.insert(40, 3);
            learned.insert(41, 3);
        }
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.game.clients[1].connection_state = STATE_IN_GAME;

        let mut frame = 1u32;
        world.frame(frame, BTreeMap::new()).unwrap();
        let _ = world.flush(p1, false);
        let _ = world.flush(p2, false);
        frame += 1;

        // 1. Check target type and range for walking and running without a pending interaction.
        assert_eq!(world.walk_or_run_to_entity(0, pmode::WALK, &[0x02, 0]), Status::BadParams);
        let mut bad_type = vec![0x02];
        bad_type.extend_from_slice(&9u32.to_le_bytes());
        bad_type.extend_from_slice(&2u32.to_le_bytes());
        assert_eq!(world.walk_or_run_to_entity(0, pmode::WALK, &bad_type), Status::BadData);

        let start = world.slots[0].as_ref().unwrap().walker.path.subtile();
        // Move Beta 6 subtiles away so Alpha has a real path to Beta.
        let beta_at = [start[0] + 6, start[1]];
        let beta_room = world.slots[1].as_ref().unwrap().walker.path.room;
        world.slots[1].as_mut().unwrap().walker.path = DynamicPath::new_player(beta_at[0], beta_at[1], beta_room, PLAYER_SIZE);
        world.game.clients[1].unit.as_mut().unwrap().position = (u32::from(beta_at[0]), u32::from(beta_at[1]));
        let beta_unit = world.area.st.units.iter_mut().find(|u| u.client == Some(1)).unwrap();
        beta_unit.pos = (i32::from(beta_at[0]), i32::from(beta_at[1]));

        let mut walk_ent = vec![0x02];
        walk_ent.extend_from_slice(&0u32.to_le_bytes());
        walk_ent.extend_from_slice(&2u32.to_le_bytes());
        world.apply(p1, &walk_ent);
        {
            let walker = &world.slots[0].as_ref().unwrap().walker;
            assert_eq!(walker.moving, Some(pmode::TOWN_WALK));
            assert_eq!(walker.entity_target, Some((0, 2)));
            assert_eq!(walker.target, None, "0x02 never arms pending interact");
        }
        world.frame(frame, BTreeMap::new()).unwrap();
        let obs_frames = messages(&mut world, p2);
        let _ = world.flush(p1, false);
        frame += 1;
        let toward_beta = |packet: &ServerMessage, mode: u8| matches!(packet,
            ServerMessage::Cast(CastPacket::ToTarget {
                unit_type: 0, unit_id: 1, flags, target_type: 0, target_id: 2, ..
            }) if *flags == mode);
        assert!(
            obs_frames.iter().any(|m| toward_beta(m, 0)),
            "observer should receive 0x10 walk-to-player: {obs_frames:02x?}"
        );

        // 2. A fresh town walk ignores Start Running. A run order can still start a run.
        world.apply(p1, &[0x53]);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(pmode::TOWN_WALK));
        let run_ent = d2_gs::movement::MoveCommand::RunToUnit { unit_type: 0, unit_id: 2 }.encode();
        world.apply(p1, &run_ent);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(pmode::RUN));
        // Stopping a run sets ordinary Walk, from which Start Running works in town.
        world.apply(p1, &[0x54]);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(pmode::WALK));
        assert_eq!(world.game.clients[0].unit.unwrap().mode, crate::egress::vitals::PlayerMode::Walk);
        world.apply(p1, &[0x53]);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(pmode::RUN));
        world.frame(frame, BTreeMap::new()).unwrap();
        let obs_run = messages(&mut world, p2);
        let _ = world.flush(p1, false);
        frame += 1;
        assert!(
            obs_run.iter().any(|m| toward_beta(m, 0x18)),
            "0x53 must broadcast run-to-unit mode 0x18: {obs_run:02x?}"
        );
        world.apply(p1, &[0x54]);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(pmode::WALK));

        // A run request with no stamina falls back to walking.
        world.game.clients[0].unit.as_mut().unwrap().stamina = 0;
        world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap().set(STAT_STAMINA, 0);
        world.apply(p1, &run_ent);
        assert_eq!(world.slots[0].as_ref().unwrap().walker.moving, Some(pmode::TOWN_WALK), "0 stamina downgrades 0x04 to TownWalk");
        // Restore stamina for subsequent tests.
        world.game.clients[0].unit.as_mut().unwrap().stamina = 90 << 8;
        world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap().set(STAT_STAMINA, 90 << 8);

        // Outdoor stamina drain: place Alpha on a non-town room, set tiny stamina, run -> drains to 0 & downgrades to Walk.
        let outdoor_room = world.act_slot(0).world.rooms.iter().position(|r| !TOWN_LEVELS.contains(&r.level)).expect("Blood Moor room");
        world.game.clients[0].unit.as_mut().unwrap().stamina = 10;
        world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap().set(STAT_STAMINA, 10);
        // A town position prevents stamina loss even when the path still names an outdoor room.
        let town_position = world.game.clients[0].unit.unwrap().position;
        let remaining = drain_walker_stamina(&world.acts[0].as_ref().unwrap().world, &mut world.area, &mut world.game, 0, Some(outdoor_room));
        assert!(remaining, "no drain while the unit stands in town");
        assert_eq!(player_stamina(&world.area, &world.game, 0), 10);
        let outdoor = &world.act_slot(0).world.rooms[outdoor_room];
        let outdoor_position = ((outdoor.origin[0] * 5 + 2) as u32, (outdoor.origin[1] * 5 + 2) as u32);
        world.game.clients[0].unit.as_mut().unwrap().position = outdoor_position;
        let remaining = drain_walker_stamina(&world.acts[0].as_ref().unwrap().world, &mut world.area, &mut world.game, 0, Some(outdoor_room));
        assert!(!remaining, "small stamina must exhaust outside town");
        assert_eq!(player_stamina(&world.area, &world.game, 0), 0);
        world.game.clients[0].unit.as_mut().unwrap().position = town_position;
        world.game.clients[0].unit.as_mut().unwrap().stamina = 90 << 8;
        world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap().set(STAT_STAMINA, 90 << 8);

        // 3. Cancel channeling and clear the server-only Inferno state.
        assert_eq!(world.cancel_channeled_skill(0, &[0x12, 0]), Status::BadParams);
        {
            let rules = world.area.st.rules.states.clone();
            let u = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
            u.states.set(&rules, STATE_INFERNO, true);
            assert!(u.state(STATE_INFERNO));
        }
        world.frame(frame, BTreeMap::new()).unwrap();
        let _ = world.flush(p1, false);
        let _ = world.flush(p2, false);
        frame += 1;
        world.apply(p1, &[0x12]);
        assert!(!world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().state(STATE_INFERNO));
        world.frame(frame, BTreeMap::new()).unwrap();
        let _ = world.flush(p1, false);
        let _ = world.flush(p2, false);
        frame += 1;

        // 4. Owner and observer see 0x26 type 5. Drop 0xFF and clear text with 0x76 on expiry.
        let mut over = vec![0x14, 0, 0];
        over.extend_from_slice(b"hi\0\0\0");
        world.apply(p1, &over);
        world.frame(frame, BTreeMap::new()).unwrap();
        let p1_over: Vec<u8> = world.flush(p1, false).concat();
        let p2_over: Vec<u8> = world.flush(p2, false).concat();
        frame += 1;
        let expected_over_prefix = [0x26, 0x05, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00];
        assert!(
            p1_over.windows(expected_over_prefix.len()).any(|w| w == expected_over_prefix)
                && p1_over.windows(2).any(|w| w == b"hi"),
            "owner must receive 0x26 type 5: {p1_over:02x?}"
        );
        assert!(
            p2_over.windows(expected_over_prefix.len()).any(|w| w == expected_over_prefix)
                && p2_over.windows(2).any(|w| w == b"hi"),
            "observer must receive 0x26 type 5: {p2_over:02x?}"
        );
        // Advance past expiry (len 2 -> 2*8 + 0x7d = 141 frames) and confirm 0x76 clear arrives.
        let mut cleared = false;
        for _ in 0..145 {
            world.frame(frame, BTreeMap::new()).unwrap();
            let out: Vec<u8> = world.flush(p1, false).concat();
            let _ = world.flush(p2, false);
            frame += 1;
            if out.windows(6).any(|w| w == [0x76, 0, 1, 0, 0, 0]) {
                cleared = true;
                break;
            }
        }
        assert!(cleared, "overhead message must expire with 0x76");

        // 5. A pending cutscene blocks trade until acknowledged.
        assert_eq!(world.cutscene_over(0, &[0x48]), Status::BadData, "0x48 without pending cutscene is BAD_DATA");
        if let Some(quests) = world.area.quests_mut() {
            quests.players[0].cutscene_pending = true;
        }
        world.sync_cutscene_flags();
        assert!(world.is_cutscene_pending(0));
        assert!(world.is_trade_busy(0));
        assert!(world.area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap().cutscene_pending);
        assert_eq!(world.cutscene_over(0, &[0x48]), Status::Ok);
        assert!(!world.is_cutscene_pending(0));
        assert!(!world.is_trade_busy(0));
        assert!(!world.area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap().cutscene_pending);

        // 6. Reset an NPC introduction and gray out a quest.
        let mut reset_intro = vec![0x4D];
        reset_intro.extend_from_slice(&0x94u16.to_le_bytes());
        assert_eq!(world.reset_npc_intro_flag(0, &reset_intro), Status::Ok);
        let mut bad_intro = vec![0x4D];
        bad_intro.extend_from_slice(&0x7fffu16.to_le_bytes());
        assert_eq!(world.reset_npc_intro_flag(0, &bad_intro), Status::BadData);

        let mut mark_quest = vec![0x58];
        mark_quest.extend_from_slice(&1u16.to_le_bytes());
        assert_eq!(world.mark_quest_done(0, &mark_quest), Status::Ok);
        let mut bad_quest = vec![0x58];
        bad_quest.extend_from_slice(&42u16.to_le_bytes());
        assert_eq!(world.mark_quest_done(0, &bad_quest), Status::BadData);

        // 7. Only 0x44 changes the staff quest. The preceding two commands do nothing.
        assert_eq!(world.staff_in_orifice_noop(0, &[0x42]), Status::Ok);
        assert_eq!(world.staff_in_orifice_noop(0, &[0x43]), Status::Ok);
        let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
        let pos = world.slots[0].as_ref().unwrap().walker.path.subtile();
        let orifice_guid = world.acts[0]
            .as_mut()
            .unwrap()
            .world
            .create_object(&mut world.area.st.map, CLASS_HORADRIC_ORIFICE, [i32::from(pos[0]) + 2, i32::from(pos[1])], room, 0)
            .unwrap();
        // Cancel (param 2) -> 0x58 type 1.
        let make_0x44 = |obj: u32, staff: u32, param: i16| {
            let mut pkt = vec![0x44, 0, 0, 0, 0];
            pkt.extend_from_slice(&obj.to_le_bytes());
            pkt.extend_from_slice(&staff.to_le_bytes());
            pkt.extend_from_slice(&param.to_le_bytes());
            pkt.extend_from_slice(&[0, 0]);
            pkt
        };
        assert_eq!(world.staff_in_orifice(0, &make_0x44(orifice_guid, 0, 2)).unwrap(), Status::Ok);
        let cancel_out: Vec<u8> = world.flush(p1, false).concat();
        let exp_cancel = send_0x58_item_accept(orifice_guid, 1, 0);
        assert!(cancel_out.windows(exp_cancel.len()).any(|w| w == exp_cancel.as_slice()), "{cancel_out:02x?}");

        // Put wrong item on cursor -> 0x58 type 4.
        let wrong_guid = {
            let loot = world.area.st.loot.as_mut().unwrap();
            let class = loot.data.tables.class_from_code(code(b"hp1 ")).expect("hp1");
            let item = test_item(9001, class, code(b"hp1 "), item_mode::CURSOR);
            loot.inventory(0).items.push(item);
            9001u32
        };
        assert_eq!(world.staff_in_orifice(0, &make_0x44(orifice_guid, wrong_guid, 3)).unwrap(), Status::Ok);
        let wrong_out: Vec<u8> = world.flush(p1, false).concat();
        let exp_wrong = send_0x58_item_accept(orifice_guid, 4, 0);
        assert!(wrong_out.windows(exp_wrong.len()).any(|w| w == exp_wrong.as_slice()), "{wrong_out:02x?}");

        // Replace cursor item with Horadric Staff ("hst ") and place into orifice -> 0x58 type 5 + a2q6 completion.
        let staff_guid = {
            let loot = world.area.st.loot.as_mut().unwrap();
            let class = loot.data.tables.class_from_code(CODE_HORADRIC_STAFF).expect("hst ");
            let inv = loot.inventory(0);
            inv.items.retain(|i| i.guid != wrong_guid);
            let staff = test_item(9002, class, CODE_HORADRIC_STAFF, item_mode::CURSOR);
            inv.items.push(staff);
            9002u32
        };
        assert_eq!(world.staff_in_orifice(0, &make_0x44(orifice_guid, staff_guid, 3)).unwrap(), Status::Ok);
        assert!(world.act_slot(0).world.portal_hold[room]);
        let accept_out: Vec<u8> = world.flush(p1, false).concat();
        let exp_accept = send_0x58_item_accept(orifice_guid, 5, 1);
        assert!(accept_out.windows(exp_accept.len()).any(|w| w == exp_accept.as_slice()), "{accept_out:02x?}");
        assert_eq!(world.act_slot(0).world.object(orifice_guid).unwrap().mode, 1, "a2q6 sets orifice mode 1 (Opening)");
        assert!(
            !world.area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap().items.iter().any(|i| i.code == CODE_HORADRIC_STAFF),
            "a2q6::on_staff_used_in_orifice must remove Horadric Staff"
        );
        assert!(world.area.quests().unwrap().players[0].record[usize::from(quest::real::STAFF)] & 1 != 0, "A2Q2/A2Q6 Staff Completed bit set");

        // 8. Hotkey assignments persist in the save.
        let mut bind = vec![0x51];
        let raw_slot3_skill36 = (3u32 << 16) | 36u32;
        bind.extend_from_slice(&raw_slot3_skill36.to_le_bytes());
        bind.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(world.set_hotkey(0, &bind), Status::Ok);
        let save = world.save_state(p1);
        assert_eq!(save.intro, Some(NpcIntroBanks { difficulty: 0, spoken: 0, intro2: kashya_bit }));
        assert_eq!(save.quests.unwrap().1[1] & (1 << QUESTSTATE_BOX_GRAYED), 1 << QUESTSTATE_BOX_GRAYED);
        let saved_hk = save.hotkeys.expect("dirty hotkeys persisted into LiveSave");
        assert_eq!(u16::from_le_bytes(saved_hk[12..14].try_into().unwrap()), 36);

        // 9. Command a hireling and an NPC.
        let p_unit = world.area.st.units.iter().position(|u| u.client == Some(0)).unwrap() as UnitId;
        let merc_guid = world
            .area
            .st
            .combat
            .summon
            .pets
            .get(&p_unit)
            .and_then(|lists| lists.get(PETTYPE_HIREABLE as usize))
            .and_then(|l| l.pets.first().copied())
            .expect("admitted hireling");
        let merc_id = world.area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == merc_guid).unwrap() as UnitId;
        let mut cmd_merc = vec![0x47];
        cmd_merc.extend_from_slice(&merc_guid.to_le_bytes());
        cmd_merc.extend_from_slice(&(pos[0] + 3).to_le_bytes());
        cmd_merc.extend_from_slice(&[0, 0]);
        cmd_merc.extend_from_slice(&(pos[1] + 2).to_le_bytes());
        cmd_merc.extend_from_slice(&[0, 0]);
        assert_eq!(world.command_mercenary(0, &cmd_merc), Status::Ok);
        assert_eq!(world.area.st.ai.current_cmd(merc_id), Some([0x0d, i32::from(pos[0] + 3), i32::from(pos[1] + 2), 0, 0]));
        let merc_out: Vec<u8> = world.flush(p1, false).concat();
        let mut expected_snd = vec![0x2C, UNIT_MONSTER as u8];
        expected_snd.extend_from_slice(&merc_guid.to_le_bytes());
        expected_snd.extend_from_slice(&SOUND_MERC_COMMAND.to_le_bytes());
        assert!(
            merc_out.windows(expected_snd.len()).any(|w| w == expected_snd.as_slice()),
            "0x47 must emit sound 15 on merc: {merc_out:02x?}"
        );

        // Move Warriv or Akara near Alpha to exercise the NPC command.
        let npc_id = world
            .area
            .st
            .units
            .iter()
            .position(|u| u.kind == UNIT_MONSTER && (u.class_id == 0x9b || u.class_id == 0x94))
            .expect("town NPC");
        world.area.st.units[npc_id].pos = (i32::from(pos[0]) + 4, i32::from(pos[1]));
        let npc_guid = world.area.st.units[npc_id].guid;
        let mut cmd_npc = vec![0x59];
        cmd_npc.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
        cmd_npc.extend_from_slice(&npc_guid.to_le_bytes());
        cmd_npc.extend_from_slice(&777u32.to_le_bytes()); // Offset 9 supplies Y to argument 1.
        cmd_npc.extend_from_slice(&888u32.to_le_bytes()); // Offset 13 supplies X to argument 2.
        assert_eq!(world.command_npc(0, &cmd_npc), Status::Ok);
        assert_eq!(world.area.npc_ai_args(npc_id as UnitId), Some((0x28, 777, 888)));
        // Non-NPC (merc) rejected by 0x59.
        let mut bad_npc = vec![0x59];
        bad_npc.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
        bad_npc.extend_from_slice(&merc_guid.to_le_bytes());
        bad_npc.extend_from_slice(&1u32.to_le_bytes());
        bad_npc.extend_from_slice(&2u32.to_le_bytes());
        assert_eq!(world.command_npc(0, &bad_npc), Status::BadTarget);

        // 10. Open-host Request::SaveFile triggers take_save_file_request().
        world.apply_quest_requests(vec![Request::SaveFile]).unwrap();
        assert!(world.take_save_file_request().is_none(), "closed game ignores Request::SaveFile");
        world.set_open_host(true);
        world.apply_quest_requests(vec![Request::SaveFile]).unwrap();
        assert!(world.take_save_file_request().is_some(), "open host arms Request::SaveFile");
        assert!(world.take_save_file_request().is_none(), "batch clears once taken");
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn resolve_entity_target_uses_stored_room_across_overlapping_acts() {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let client = Client {
            guid: 1,
            class: 1,
            level: 10,
            unit: Some(PlayerVitals {
                hitpoints: 200 << 8,
                max_life: 200 << 8,
                mana: 100 << 8,
                max_mana: 100 << 8,
                stamina: 90 << 8,
                max_stamina: 90 << 8,
                ..PlayerVitals::default()
            }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
        let player = LivePlayer {
            native_items: None,
            client: client.clone(),
            strength: 40,
            dexterity: 25,
            vitality: 25,
            energy: 35,
            armor_class: 5,
            stat_points: 0,
            new_skills: 0,
            gold_bank: 0,
            saved_stats: Vec::new(),
            spoken: 0,
            intro2: 0,
            items: None,
            gold: 100,
            expansion: true,
            difficulty: 0,
            ladder: false,
            quest_record: [0; 48],
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        };

        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.ensure_act(1).unwrap();

        let start = world.slots[0].as_ref().unwrap().walker.path.subtile();
        let pos = (i32::from(start[0]) + 2, i32::from(start[1]));
        let act1_room = world.area.st.map.room_at(pos.0, pos.1).expect("Act I room at pos");
        assert_eq!(world.area.st.map.room_act(act1_room), 0);

        let mut overlap = crate::path::CollisionMap::default();
        overlap.add_room(crate::path::RoomGrid::new(pos.0 - 5, pos.1 - 5, 10, 10, false));
        let act2_room = world.area.st.map.append_act(1, overlap);
        assert_ne!(act2_room, act1_room);
        assert_eq!(world.area.st.map.room_act(act2_room), 1);
        assert_eq!(world.area.st.map.room_at(pos.0, pos.1), Some(act1_room));

        let owner = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
        let corpse_guid = 7001u32;
        world.area.place_loaded_body(owner, corpse_guid, pos, Some(act2_room as u32));

        let item_guid = 7002u32;
        let mut ground = test_item(item_guid, 0, code(b"hp1 "), item_mode::GROUND);
        ground.pos = pos;
        world
            .area
            .st
            .loot
            .as_mut()
            .unwrap()
            .items
            .push(crate::item::ground::GroundItem::new(ground, Some(act2_room as u32)));

        let corpse_target = resolve_entity_target(&world.act_slot(1).world, &world.area, UNIT_PLAYER, corpse_guid)
            .expect("corpse target");
        assert_eq!(corpse_target.room, Some(act2_room));
        assert_eq!(corpse_target.pos, [pos.0 as u16, pos.1 as u16]);

        let ground_target = resolve_entity_target(&world.act_slot(1).world, &world.area, UNIT_ITEM, item_guid)
            .expect("ground item target");
        assert_eq!(ground_target.room, Some(act2_room));
        assert_eq!(ground_target.pos, [pos.0 as u16, pos.1 as u16]);

        // An Act I player must reject walking to an overlapping-coordinate target stored in Act II.
        let walk_corpse =
            d2_gs::movement::MoveCommand::WalkToUnit { unit_type: u32::from(UNIT_PLAYER), unit_id: corpse_guid }
                .encode();
        assert_eq!(world.walk_or_run_to_entity(0, pmode::WALK, &walk_corpse), Status::BadTarget);
        let walk_item =
            d2_gs::movement::MoveCommand::WalkToUnit { unit_type: u32::from(UNIT_ITEM), unit_id: item_guid }.encode();
        assert_eq!(world.walk_or_run_to_entity(0, pmode::WALK, &walk_item), Status::BadTarget);

        // Fallback to coordinate lookup only when the stored room is None.
        world.area.st.combat.corpses.iter_mut().find(|c| c.guid == corpse_guid).unwrap().room = None;
        world.area.st.loot.as_mut().unwrap().items.iter_mut().find(|i| i.item.guid == item_guid).unwrap().room = None;
        assert_eq!(
            resolve_entity_target(&world.act_slot(1).world, &world.area, UNIT_PLAYER, corpse_guid).unwrap().room,
            Some(act1_room)
        );
        assert_eq!(
            resolve_entity_target(&world.act_slot(1).world, &world.area, UNIT_ITEM, item_guid).unwrap().room,
            Some(act1_room)
        );
    }
}
