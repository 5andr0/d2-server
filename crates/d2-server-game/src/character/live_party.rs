//! Handle party membership, invitations, hostility, corpse access, mute and squelch in the live
//! world.
//!
//! Each client's `player_list` stores its relationships. Mirror membership changes into
//! `Client::party_id` so the area and outgoing packets agree. Visit players in
//! `frame::player_unit_order` and measure hostility delays on the 40 ms frame clock.

use crate::egress::{
    frame::{self, Game, NO_PARTY, relation},
    writers::{self, EventMessage},
};

/// Parties and their members are both stored newest first.
#[derive(Clone, Debug, Default)]
pub(super) struct PartyControl {
    parties: Vec<(u16, Vec<u32>)>,
    /// Next party ID to try.
    next_id: u16,
}

/// The inputs of one party screen command the party code reads from the unit model.
pub(super) struct ScreenInputs {
    /// Level by client index, or zero without a player unit.
    pub(super) levels: Vec<i32>,
    /// Whether the acting player occupies a town room.
    pub(super) in_town: bool,
    /// Current time in milliseconds on the frame clock.
    pub(super) now: u32,
}

/// Effects the caller applies after dispatching a party command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ScreenOutcome {
    /// Whether the action rejected its parameters.
    pub(super) bad_params: bool,
    /// Destroy the declaring player's portals after dispatch. Room deletions are queued, so this
    /// preserves packet order.
    pub(super) destroy_portal_pair: bool,
    /// Play a private player sound along with the next room update.
    pub(super) sound: Option<u16>,
}

/// Sound 0x13 for a declaration during the cooldown.
const SOUND_HOSTILE_DELAY: u16 = 0x13;
/// Hostility cooldown expires 60 seconds after declaration.
const HOSTILE_REDECLARE_MS: u32 = 60000;
/// Both players must be at least level 9 for hostility.
pub(super) const HOSTILE_MIN_LEVEL: i32 = 9;
/// Event 0x10 for a declaration during the cooldown.
const EVENT_HOSTILE_DELAY: u8 = 0x10;
/// Relationship masks for corpse access (1), mute (2) and squelch (4).
const RELATION_LOOT: u32 = 1;
const RELATION_MUTE: u32 = 2;
const RELATION_SQUELCH: u32 = 4;
/// Message type for a 0x5A player event.
const EVENT_PARTY_SCREEN: u8 = 7;

impl PartyControl {
    /// Find the party containing this GUID, or return 0xFFFF.
    pub(super) fn party_of(&self, guid: u32) -> u16 {
        self.parties
            .iter()
            .find(|(_, members)| members.contains(&guid))
            .map_or(NO_PARTY, |(id, _)| *id)
    }

    /// Visit each party's members newest first.
    pub(super) fn order(&self) -> Vec<(u16, Vec<u32>)> {
        self.parties.clone()
    }

    fn members(&self, id: u16) -> Vec<u32> {
        self.parties.iter().find(|(party, _)| *party == id).map(|(_, members)| members.clone()).unwrap_or_default()
    }

    /// Prepend a party with the next free ID, skipping values below 3.
    fn create_party(&mut self) -> u16 {
        let mut id = self.next_id.max(3);
        while self.parties.iter().any(|(party, _)| *party == id) {
            id = id.wrapping_add(1).max(3);
        }
        self.next_id = id.wrapping_add(1);
        self.parties.insert(0, (id, Vec::new()));
        id
    }
}

/// Find a placed player by GUID.
fn player(game: &Game, guid: u32) -> Option<usize> {
    game.clients.iter().position(|client| client.unit.is_some() && client.guid == guid)
}

/// Copy current membership into each client's `party_id`.
fn sync_party_ids(game: &mut Game, control: &PartyControl) {
    for client in &mut game.clients {
        if client.unit.is_some() {
            client.party_id = control.party_of(client.guid);
        }
    }
}

/// Read selected relationship bits in one direction.
pub(super) fn flags_masked(game: &Game, unit: usize, other: usize, mask: u32) -> u32 {
    if unit == other {
        return 0;
    }
    game.clients[unit].list_entry(game.clients[other].guid).map_or(0, |entry| entry.relationship_flags & mask)
}

/// Read all relationship flags in one direction.
fn flags(game: &Game, unit: usize, other: usize) -> u16 {
    if unit == other {
        return 0;
    }
    game.clients[unit].list_entry(game.clients[other].guid).map_or(0, |entry| entry.relationship_flags as u16)
}

/// Read the party relationship. Self returns 1 and a missing entry returns 0.
fn is_partied(game: &Game, unit: usize, other: usize) -> u16 {
    if unit == other {
        return 1;
    }
    game.clients[unit].list_entry(game.clients[other].guid).map_or(0, |entry| entry.is_partied)
}

/// Update the party relationship for distinct players only.
fn set_relationship(game: &mut Game, unit: usize, other: usize, value: u16) {
    if unit == other {
        return;
    }
    let guid = game.clients[other].guid;
    if let Some(entry) = game.clients[unit].list_entry_mut(guid) {
        entry.is_partied = value;
    }
}

/// Broadcast a 0x8C relationship update to all players.
fn broadcast_flags(game: &mut Game, unit_guid: u32, other_guid: u32, flags: u16) {
    let packet = writers::player_flags(unit_guid, other_guid, flags);
    for index in frame::player_unit_order(game) {
        game.clients[index].queue_packet(&packet);
    }
}

/// Set or clear the requested bits and broadcast the resulting flags in 0x8C.
fn send_relationship_status(game: &mut Game, unit: usize, other: usize, mask: u32, set: bool) {
    if unit == other {
        return;
    }
    let other_guid = game.clients[other].guid;
    let Some(entry) = game.clients[unit].list_entry_mut(other_guid) else { return };
    if set {
        entry.relationship_flags |= mask;
    } else {
        entry.relationship_flags &= !mask;
    }
    let flags = entry.relationship_flags as u16;
    broadcast_flags(game, game.clients[unit].guid, other_guid, flags);
}

/// Broadcast the current relationship flags without changing them.
fn send_relationship_for_player(game: &mut Game, unit: usize, other: usize) {
    if unit == other {
        return;
    }
    let other_guid = game.clients[other].guid;
    let Some(entry) = game.clients[unit].list_entry(other_guid) else { return };
    let flags = entry.relationship_flags as u16;
    broadcast_flags(game, game.clients[unit].guid, other_guid, flags);
}

/// Send the target's 0x75 roster row to one client.
fn send_roster(game: &mut Game, control: &PartyControl, levels: &[i32], unit: usize, target: usize) {
    let packet = writers::roster_update(
        game.clients[target].guid,
        control.party_of(game.clients[target].guid),
        levels.get(target).copied().unwrap_or(0) as u16,
        flags(game, unit, target),
        is_partied(game, unit, target),
    );
    game.clients[unit].queue_packet(&packet);
}

/// Send the other player's 0x8D party assignment to one client.
fn send_party(game: &mut Game, control: &PartyControl, unit: usize, other: usize) {
    let guid = game.clients[other].guid;
    let packet = writers::player_party(guid, control.party_of(guid));
    game.clients[unit].queue_packet(&packet);
}

/// Broadcast a player's 0x8D party assignment.
fn broadcast_party(game: &mut Game, control: &PartyControl, unit: usize) {
    let guid = game.clients[unit].guid;
    let packet = writers::player_party(guid, control.party_of(guid));
    for index in frame::player_unit_order(game) {
        game.clients[index].queue_packet(&packet);
    }
}

/// Send a type-7 0x5A event in the color selected by its code.
fn send_player_event(game: &mut Game, to: usize, guid: u32, code: u8) {
    let color = match code {
        1 | 2 => 4,
        3 => 8,
        4 => 0,
        5 | 7 | 8 => 2,
        6 | 9..=11 => 9,
        _ => 3,
    };
    let event = EventMessage { message_type: EVENT_PARTY_SCREEN, color, arg: guid, arg_types: code, ..EventMessage::default() };
    if let Ok(packet) = writers::system_message(&event) {
        game.clients[to].queue_packet(&packet);
    }
}

/// Return the hostility deadline, or zero for self and missing entries.
fn hostile_delay(game: &Game, unit: usize, other: usize) -> u32 {
    if unit == other {
        return 0;
    }
    game.clients[unit].list_entry(game.clients[other].guid).map_or(0, |entry| entry.hostile_delay)
}

/// Store the pair's deadline and record the time of the player's declaration.
fn set_hostile_delay(game: &mut Game, unit: usize, other: usize, value: u32, now: u32) {
    if unit != other {
        let guid = game.clients[other].guid;
        if let Some(entry) = game.clients[unit].list_entry_mut(guid) {
            entry.hostile_delay = value;
        }
    }
    game.clients[unit].hostile_delay_tick = now;
}

/// Check whether the player has marked any placed player hostile.
pub(super) fn has_hostile_player(game: &Game, player: usize) -> bool {
    frame::player_unit_order(game).into_iter().any(|unit| flags_masked(game, player, unit, relation::HOSTILE) != 0)
}

/// Ensure the entry exists and broadcast hostility in this direction.
fn set_hostile_relation(game: &mut Game, unit: usize, other: usize) {
    frame::add_player_entry(game, unit, other);
    send_relationship_status(game, unit, other, relation::HOSTILE, true);
}

/// Ensure the entry exists and broadcast the cleared flag in this direction.
fn clear_hostile_relation(game: &mut Game, unit: usize, other: usize) {
    frame::add_player_entry(game, unit, other);
    send_relationship_status(game, unit, other, relation::HOSTILE, false);
}

fn add_both(game: &mut Game, unit: usize, other: usize) {
    frame::add_player_entry(game, unit, other);
    frame::add_player_entry(game, other, unit);
}

/// Prepend the member, broadcast 0x8D and clear hostility both ways with older members.
fn add_unit_to_party(game: &mut Game, control: &mut PartyControl, id: u16, unit: usize) {
    let guid = game.clients[unit].guid;
    let Some((_, members)) = control.parties.iter_mut().find(|(party, _)| *party == id) else { return };
    if members.contains(&guid) {
        return;
    }
    members.insert(0, guid);
    let older: Vec<u32> = members[1..].to_vec();
    sync_party_ids(game, control);
    broadcast_party(game, control, unit);
    for member in older {
        if let Some(member) = player(game, member) {
            clear_hostile_relation(game, unit, member);
            clear_hostile_relation(game, member, unit);
        }
    }
}

/// Refresh both players' relationships and roster rows. Self needs only one row.
fn send_player_party_info(game: &mut Game, control: &PartyControl, levels: &[i32], unit: usize, target: usize) {
    if unit == target {
        send_roster(game, control, levels, unit, unit);
        return;
    }
    set_relationship(game, unit, target, 0);
    let partied = control.party_of(game.clients[unit].guid) != NO_PARTY;
    set_relationship(game, target, unit, u16::from(partied));
    send_roster(game, control, levels, unit, target);
    send_roster(game, control, levels, target, unit);
}

/// Refresh the target's party information with every placed player.
fn send_all_players_party_info(game: &mut Game, control: &PartyControl, levels: &[i32], target: usize) {
    for unit in frame::player_unit_order(game) {
        send_player_party_info(game, control, levels, unit, target);
    }
}

/// Unlink the member, refresh roster rows and send its 0x8D. Disband parties with fewer than two
/// members left.
pub(super) fn remove_unit_from_party(game: &mut Game, control: &mut PartyControl, levels: &[i32], unit: usize) {
    let guid = game.clients[unit].guid;
    let id = control.party_of(guid);
    if id == NO_PARTY {
        return;
    }
    if let Some((_, members)) = control.parties.iter_mut().find(|(party, _)| *party == id)
        && let Some(at) = members.iter().position(|&member| member == guid)
    {
        members.remove(at);
        sync_party_ids(game, control);
        send_all_players_party_info(game, control, levels, unit);
        send_party(game, control, unit, unit);
    }
    if control.members(id).len() > 1 {
        return;
    }
    disband_party(game, control, levels, id);
}

/// Unlink the party, then refresh roster rows and send 0x8D for each member.
fn disband_party(game: &mut Game, control: &mut PartyControl, levels: &[i32], id: u16) {
    let Some(at) = control.parties.iter().position(|(party, _)| *party == id) else { return };
    let (_, members) = control.parties.remove(at);
    sync_party_ids(game, control);
    for member in members {
        let Some(member) = player(game, member) else { continue };
        send_all_players_party_info(game, control, levels, member);
        send_party(game, control, member, member);
    }
}

/// Visit placed members newest first. Party ID 0xFFFF has no members.
fn party_members(game: &Game, control: &PartyControl, id: u16) -> Vec<usize> {
    if id == NO_PARTY {
        return Vec::new();
    }
    control.members(id).into_iter().filter_map(|guid| player(game, guid)).collect()
}

/// Ensure both entries exist, change the flag if the masked value differs from the requested state
/// and send 0x75 both ways.
fn send_player_info(game: &mut Game, control: &PartyControl, levels: &[i32], mask: u32, state: u32, unit: usize, target: usize) {
    add_both(game, unit, target);
    if flags_masked(game, unit, target, mask) != state {
        send_relationship_status(game, unit, target, mask, state != 0);
    }
    send_roster(game, control, levels, unit, target);
    send_roster(game, control, levels, target, unit);
}

/// Dispatch party actions through 10. The 0x5D and 0x5E handlers reject larger values.
pub(super) fn dispatch_action(
    game: &mut Game,
    control: &mut PartyControl,
    inputs: &ScreenInputs,
    unit: usize,
    action: u8,
    target_guid: u32,
    arg: u32,
) -> ScreenOutcome {
    let mut outcome = ScreenOutcome::default();
    let Some(target) = player(game, target_guid) else { return outcome };
    let levels = &inputs.levels;
    match action {
        1 => {
            // Only hardcore players can grant corpse access.
            if !game.clients[unit].hardcore {
                return outcome;
            }
            send_player_info(game, control, levels, RELATION_LOOT, arg, unit, target);
            let class = game.clients[unit].class;
            let code = match (class <= 1 || class == 6, arg != 0) {
                (true, true) => 2,
                (true, false) => 0xB,
                (false, true) => 1,
                (false, false) => 0xA,
            };
            let guid = game.clients[unit].guid;
            send_player_event(game, target, guid, code);
        }
        2 => send_player_info(game, control, levels, RELATION_MUTE, arg, unit, target),
        3 => send_player_info(game, control, levels, RELATION_SQUELCH, arg, unit, target),
        4 => toggle_hostile(game, control, inputs, unit, target, arg, &mut outcome),
        6 => send_party_invite(game, unit, target),
        7 => cancel_party_invite(game, control, unit, target),
        8 => accept_party_invite(game, control, unit, target),
        9 => leave_party(game, control, levels, unit),
        // Slots 0 and 5 are unused. Action 10 passes the range check but has no handler. All three
        // leave state unchanged and send no reply.
        _ => {}
    }
    outcome
}

/// Apply town, level and cooldown checks before changing hostility.
fn toggle_hostile(
    game: &mut Game,
    control: &mut PartyControl,
    inputs: &ScreenInputs,
    unit: usize,
    target: usize,
    want: u32,
    outcome: &mut ScreenOutcome,
) {
    let level = |index: usize| inputs.levels.get(index).copied().unwrap_or(0);
    if !inputs.in_town || level(unit) < HOSTILE_MIN_LEVEL || level(target) < HOSTILE_MIN_LEVEL {
        outcome.bad_params = true;
        return;
    }
    add_both(game, unit, target);
    // The masked flag (0 or 8) against the raw request (0 or 1): only 0 == 0 matches.
    if flags_masked(game, unit, target, relation::HOSTILE) == want {
        send_relationship_for_player(game, unit, target);
        send_relationship_for_player(game, target, unit);
        return;
    }
    if flags_masked(game, unit, target, relation::HOSTILE) == 0 && level(target) < HOSTILE_MIN_LEVEL {
        return;
    }
    if want == 0 {
        clear_hostile_relation(game, unit, target);
        let guid = game.clients[unit].guid;
        send_player_event(game, target, guid, 4);
        return;
    }
    let now = inputs.now;
    if hostile_delay(game, unit, target) > now {
        outcome.sound = Some(SOUND_HOSTILE_DELAY);
        let event = EventMessage { message_type: EVENT_HOSTILE_DELAY, ..EventMessage::default() };
        if let Ok(packet) = writers::system_message(&event) {
            game.clients[unit].queue_packet(&packet);
        }
        send_relationship_for_player(game, unit, target);
        send_relationship_for_player(game, target, unit);
        return;
    }
    set_hostile_delay(game, unit, target, now.wrapping_add(HOSTILE_REDECLARE_MS), now);
    set_hostile_with_party(game, control, &inputs.levels, target, unit);
    outcome.destroy_portal_pair = true;
    let party = control.party_of(game.clients[unit].guid);
    if party != NO_PARTY && party == control.party_of(game.clients[target].guid) {
        leave_party(game, control, &inputs.levels, unit);
    }
}

/// Declare hostility toward an unpartied target or eligible members of the target's party.
fn set_hostile_with_party(game: &mut Game, control: &PartyControl, levels: &[i32], target: usize, unit: usize) {
    let level = |index: usize| levels.get(index).copied().unwrap_or(0);
    let party = control.party_of(game.clients[target].guid);
    let unit_guid = game.clients[unit].guid;
    if party == NO_PARTY {
        set_hostile_relation(game, unit, target);
        set_hostile_relation(game, target, unit);
        send_player_event(game, target, unit_guid, 3);
        return;
    }
    if level(unit) < HOSTILE_MIN_LEVEL {
        return;
    }
    for member in party_members(game, control, party) {
        // Skip the declaring player and members below the minimum level.
        if member == unit || level(member) < HOSTILE_MIN_LEVEL {
            continue;
        }
        set_hostile_relation(game, unit, member);
        set_hostile_relation(game, member, unit);
        send_player_event(game, member, unit_guid, 3);
    }
}

/// Record outgoing and incoming invitations as 4 and 2, then refresh both clients.
fn send_party_invite(game: &mut Game, unit: usize, target: usize) {
    add_both(game, unit, target);
    if is_partied(game, unit, target) == 0 {
        set_relationship(game, unit, target, 4);
        set_relationship(game, target, unit, 2);
        let guid = game.clients[unit].guid;
        send_player_event(game, target, guid, 5);
    }
    frame::send_relationship_status(game, unit, target);
    frame::send_relationship_status(game, target, unit);
}

/// Cancel an outgoing invitation and restore each player's current party status.
fn cancel_party_invite(game: &mut Game, control: &PartyControl, unit: usize, target: usize) {
    add_both(game, unit, target);
    if is_partied(game, unit, target) == 4 {
        let target_partied = control.party_of(game.clients[target].guid) != NO_PARTY;
        set_relationship(game, unit, target, u16::from(target_partied));
        let unit_partied = control.party_of(game.clients[unit].guid) != NO_PARTY;
        set_relationship(game, target, unit, u16::from(unit_partied));
        let guid = game.clients[unit].guid;
        send_player_event(game, target, guid, 6);
    }
    frame::send_relationship_status(game, unit, target);
    frame::send_relationship_status(game, target, unit);
}

/// Accept only an incoming invitation. Create a party if the inviter has none.
fn accept_party_invite(game: &mut Game, control: &mut PartyControl, unit: usize, inviter: usize) {
    let mut id = control.party_of(game.clients[inviter].guid);
    add_both(game, unit, inviter);
    if is_partied(game, unit, inviter) != 2 {
        frame::send_relationship_status(game, inviter, unit);
        frame::send_relationship_status(game, unit, inviter);
        return;
    }
    if id == NO_PARTY {
        id = control.create_party();
        add_unit_to_party(game, control, id, inviter);
        add_unit_to_party(game, control, id, unit);
        refresh_player_list_relationships(game, control, inviter);
    } else {
        add_unit_to_party(game, control, id, unit);
    }
    refresh_player_list_relationships(game, control, unit);
    let inviter_guid = game.clients[inviter].guid;
    send_player_event(game, unit, inviter_guid, 8);
    for player in frame::player_unit_order(game) {
        assign_player_to_party(game, control, player, inviter, unit, id);
    }
}

/// Refresh incoming invitations from placed players. If the inviter joined a party, replace state
/// 2 with party membership and send 0x8B.
fn refresh_player_list_relationships(game: &mut Game, control: &PartyControl, unit: usize) {
    let guids: Vec<u32> = game.clients[unit].player_list.iter().map(|entry| entry.guid).collect();
    for guid in guids {
        if game.clients[unit].list_entry(guid).is_none_or(|entry| entry.is_partied != 2) {
            continue;
        }
        let Some(other) = player(game, guid) else { continue };
        let partied = control.party_of(guid) != NO_PARTY;
        if let Some(entry) = game.clients[unit].list_entry_mut(guid) {
            entry.is_partied = u16::from(partied);
        }
        frame::send_relationship_status(game, unit, other);
    }
}

/// Refresh both sides after a join, preserving outstanding invitations.
fn refresh_player_status(game: &mut Game, control: &PartyControl, unit1: usize, unit2: usize) {
    if game.clients[unit1].guid == game.clients[unit2].guid {
        return;
    }
    if control.party_of(game.clients[unit1].guid) == NO_PARTY {
        if is_partied(game, unit2, unit1) == 4 {
            set_relationship(game, unit1, unit2, 2);
            return;
        }
        set_relationship(game, unit2, unit1, 0);
    } else {
        set_relationship(game, unit2, unit1, 1);
    }
    set_relationship(game, unit1, unit2, 1);
}

/// Refresh one observer's view of the inviter and new member. Notify existing members with event
/// 7.
fn assign_player_to_party(game: &mut Game, control: &PartyControl, unit: usize, inviter: usize, acceptor: usize, id: u16) {
    let old = control.party_of(game.clients[unit].guid);
    add_both(game, unit, inviter);
    add_both(game, unit, acceptor);
    refresh_player_status(game, control, unit, inviter);
    refresh_player_status(game, control, unit, acceptor);
    if old == id && old != NO_PARTY && unit != acceptor {
        let guid = game.clients[acceptor].guid;
        send_player_event(game, unit, guid, 7);
    }
    frame::send_relationship_status(game, unit, inviter);
    frame::send_relationship_status(game, unit, acceptor);
    broadcast_party(game, control, unit);
}

/// Send event 9 to the other members before removing the player.
fn leave_party(game: &mut Game, control: &mut PartyControl, levels: &[i32], unit: usize) {
    let party = control.party_of(game.clients[unit].guid);
    let guid = game.clients[unit].guid;
    for member in party_members(game, control, party) {
        if member != unit {
            send_player_event(game, member, guid, 9);
        }
    }
    remove_unit_from_party(game, control, levels, unit);
}

#[cfg(test)]
#[path = "live_party_tests.rs"]
mod tests;
