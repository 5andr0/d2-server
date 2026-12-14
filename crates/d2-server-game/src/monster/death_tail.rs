//! Player death creates a [`Corpse`] revealed with its room. Live games handle resurrection
//! immediately. Standalone encounters report the requested town in [`DeathRequests`].

use super::*;
use crate::egress::writers;
use crate::monster::live::{Area, PLAYER_FOOTPRINT, set_player_alignment};
use crate::monster::states::{self, UnitStates};
use crate::monster::unit_queue::QueuedMsg;
use crate::world::transition::INIT_ATTRIBUTE_STATS;
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, movement::ServerMotion};

/// A corpse is a targetable player body in mode 0x11 that cannot be attacked.
#[derive(Clone, Debug)]
pub(crate) struct Corpse {
    pub(crate) guid: u32,
    pub(crate) owner: UnitId,
    pub(crate) class: i32,
    pub(crate) pos: (i32, i32),
    /// Recoverable experience equals 75 percent of the loss.
    pub(crate) experience: i32,
    /// Gold to drop in piles at the corpse.
    pub(crate) gold: i32,
    /// The equipped items cloned into the body inventory (body locations 0..=12).
    pub(crate) items: Vec<Equipped>,
    /// Room containing the corpse.
    pub(crate) room: Option<u32>,
    /// Character name copied from the owning client.
    pub(crate) name: Vec<u8>,
    /// Player body state.
    pub(crate) states: UnitStates,
    /// Set for every viewer in the death frame. Restored bodies start with it clear.
    pub(crate) fresh: bool,
    /// Placement and reactivation both link the body for a Dead mode update.
    pub(crate) update_link: u64,
    /// Player and object link counts when the saved body entered town.
    pub(crate) placement_mark: Option<(usize, usize)>,
    /// Persistent insertion order, independent of frame updates. Zero while the room is unloaded.
    pub(crate) room_link: u64,
    /// Pending messages belong to the body, independently of the owner's queue.
    pub(crate) queue: Vec<QueuedMsg>,
    /// Clients that have already received this corpse's initial update.
    revealed: Vec<usize>,
    /// Reveals append to the list. Only the prefix from earlier frames gets item updates.
    known_viewers: usize,
}

impl Corpse {
    /// An inactive record retains the room and coordinates for reactivation.
    /// The body's own path has no room and reads as (0, 0) in the meantime.
    pub(crate) fn placement(&self) -> Option<(u32, (i32, i32))> {
        self.room.filter(|_| self.room_link != 0).map(|room| (room, self.pos))
    }

    pub(crate) fn was_visible_to(&self, client: usize) -> bool {
        self.revealed[..self.known_viewers].contains(&client)
    }

    pub(crate) fn finish_updates(&mut self) {
        self.fresh = false;
        self.update_link = 0;
        self.placement_mark = None;
        self.states.clear_changes();
        self.queue.clear();
        self.known_viewers = self.revealed.len();
    }
}

/// State identifying a player body.
const STATE_PLAYERBODY: u32 = 7;
/// Dead mode maps to stop message byte 9.
const DEAD_MODE_BYTE: u8 = 9;

fn corpse_states(st: &State, guid: u32) -> UnitStates {
    let mut states = UnitStates::default();
    set_player_alignment(&mut states, &st.rules.states, guid);
    states.set(&st.rules.states, STATE_PLAYERBODY, true);
    states
}

impl Area {
    fn corpse_init_packets(&self, game: &Game, index: usize, corpse: &Corpse) -> Vec<Vec<u8>> {
        let guid = corpse.guid;
        let owner = self.st.units.get(corpse.owner as usize);
        // Party membership follows the inventory owner. Relationship lookups use the body GUID.
        let party = owner.and_then(|u| u.client).and_then(|i| game.clients.get(i)).map_or(NO_PARTY, |c| c.party_id);
        let entry = game.clients[index].list_entry(guid);
        let mut packets = vec![
            ServerMessage::CreatePlayer(s2c::CreatePlayer {
                unit_id: guid,
                class_id: corpse.class as u8,
                name: corpse.name.iter().copied().take(15).collect(),
                x: corpse.pos.0 as u16,
                y: corpse.pos.1 as u16,
            })
            .encode(),
            writers::roster_update(guid, party, 0, entry.map_or(0, |e| e.relationship_flags as u16), entry.map_or(0, |e| e.is_partied)),
        ];
        // The body is a separate player unit with no level or initial base attributes, even
        // when its owner is the recipient.
        for stat in INIT_ATTRIBUTE_STATS {
            packets.push(ServerMessage::UnitStat(s2c::UnitStat { unit_id: guid, stat, value: 0 }).encode());
        }
        packets.push(ServerMessage::Motion(ServerMotion::Corpse {
            player_message: true,
            assign: corpse.fresh,
            owner: owner.map_or(u32::MAX, |u| u.guid),
            corpse: guid,
        }).encode());
        packets.push(states::list_packet(UNIT_PLAYER as u8, guid, &corpse.states, &self.st.rules.states));
        packets.push(player_mode_packet(guid, DEAD_MODE_BYTE, corpse.pos, 0, 0, 0));
        packets.extend(self.st.drain_unit_queue(game, index, None, guid, &corpse.queue));
        packets.push(writers::byte_int(0x76, UNIT_PLAYER as u8, guid));
        packets
    }

    pub(crate) fn reveal_corpse(&mut self, game: &mut Game, index: usize, at: usize) {
        let corpse = &self.st.combat.corpses[at];
        if corpse.revealed.contains(&index) {
            return;
        }
        for packet in self.corpse_init_packets(game, index, corpse) {
            game.clients[index].queue_packet(&packet);
        }
        self.st.combat.corpses[at].revealed.push(index);
    }

    /// Room entry initializes existing bodies. During the frame sweep, leave newly
    /// linked bodies in the same update order as the other units in their room.
    pub(crate) fn reveal_corpses_in_rooms(&mut self, game: &mut Game, index: usize, rooms: &[u32], defer_linked: bool) {
        for at in 0..self.st.combat.corpses.len() {
            let corpse = &self.st.combat.corpses[at];
            if corpse.room_link == 0 || (defer_linked && corpse.update_link != 0) || !corpse.room.is_some_and(|r| rooms.contains(&r)) {
                continue;
            }
            self.reveal_corpse(game, index, at);
        }
    }

    pub(crate) fn reveal_corpses(&mut self, game: &mut Game, index: usize, rooms: &[u32]) {
        self.reveal_corpses_in_rooms(game, index, rooms, false);
    }

    /// Initialization skips the body's inventory but does not consume its pending
    /// mode, queue or graphics changes. Every viewer receives the same update.
    pub(crate) fn send_corpse_update(&mut self, game: &mut Game, index: usize, at: usize) {
        self.reveal_corpse(game, index, at);
        let corpse = &self.st.combat.corpses[at];
        let guid = corpse.guid;
        game.clients[index].queue_packet(&player_mode_packet(guid, DEAD_MODE_BYTE, corpse.pos, 0, 0, 0));
        let queue = self.st.drain_unit_queue(game, index, None, guid, &corpse.queue);
        for packet in queue.into_iter().chain(states::delta_packets(UNIT_PLAYER as u8, guid, &corpse.states, &self.st.rules.states)) {
            game.clients[index].queue_packet(&packet);
        }
    }

    pub(crate) fn deactivate_corpses(&mut self, room: u32) {
        for corpse in self.st.combat.corpses.iter_mut().filter(|c| c.room == Some(room)) {
            corpse.room_link = 0;
            corpse.update_link = 0;
            corpse.placement_mark = None;
        }
    }

    pub(crate) fn restore_corpses(&mut self, room: u32) {
        for at in 0..self.st.combat.corpses.len() {
            let corpse = &mut self.st.combat.corpses[at];
            if corpse.room != Some(room) || corpse.room_link != 0 {
                continue;
            }
            // Relocation allocates a player path in the new grid and enters idle
            // before restoring Dead. The player cross and its blocking center remain.
            let (x, y) = corpse.pos;
            let grid = self.st.map.room_at_near(Some(room as usize), x, y);
            PLAYER_FOOTPRINT.add(&mut self.st.map, grid, x, y);
            corpse.room_link = crate::unit_guids::next_room_link();
            corpse.update_link = corpse.room_link;
            // Relocation starts another poll. Unloading the room leaves the
            // body's previous party timers running.
            let (owner, guid) = (corpse.owner, corpse.guid);
            self.with_ctx(|ctx| ctx.arm_body_poll(owner, guid));
        }
    }

    /// Allocate a loaded corpse GUID from the host player counter or above all player and corpse
    /// GUIDs known to the area.
    pub(crate) fn loaded_body_guid(&mut self, owner_guid: u32) -> u32 {
        if let Some(counter) = self.st.combat.player_guids.as_ref() {
            return counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let known = self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER).map(|u| u.guid).chain(self.st.combat.corpses.iter().map(|c| c.guid));
        known.chain(std::iter::once(owner_guid)).max().unwrap_or(0) + 1
    }

    /// A saved body starts without a room. Its first move links it into town but the
    /// collision transfer needs an old room, so it leaves the landing cells unchanged.
    pub(crate) fn place_loaded_body(&mut self, owner: UnitId, guid: u32, pos: (i32, i32), room: Option<u32>) {
        let class = self.st.units[owner as usize].class_id;
        let states = corpse_states(&self.st, guid);
        let name = self.st.combat.names.get(&owner).cloned().unwrap_or_default();
        let room_link = crate::unit_guids::next_room_link();
        let body = Corpse {
            guid, owner, class, pos, experience: 0, gold: 0, items: Vec::new(), room, name, states,
            fresh: false, update_link: room_link, placement_mark: None, room_link,
            queue: Vec::new(), revealed: Vec::new(), known_viewers: 0,
        };
        self.st.combat.corpses.push(body);
        self.with_ctx(|ctx| ctx.arm_body_poll(owner, guid));
        if let Some(body) = self.st.loot.as_mut().and_then(|loot| loot.corpses.iter_mut().find(|c| c.guid == guid)) {
            body.room = room;
        }
    }

    /// Keep the join's position among other room links until all viewers have been updated.
    pub(crate) fn mark_body_placement(&mut self, guid: u32, game: &Game) {
        let body = self.st.combat.corpses.iter_mut().rev().find(|c| c.guid == guid).expect("just placed the body");
        body.placement_mark = Some(crate::egress::frame::link_mark(game));
    }

    /// Forget one viewer without disturbing the other viewers' inventory updates.
    pub(crate) fn remove_corpse_for(&mut self, game: &mut Game, index: usize, id: usize) {
        let corpse = &mut self.st.combat.corpses[id];
        let Some(at) = corpse.revealed.iter().position(|&c| c == index) else { return };
        corpse.revealed.remove(at);
        if at < corpse.known_viewers {
            corpse.known_viewers -= 1;
        }
        let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_PLAYER as u8, unit_id: corpse.guid });
        game.clients[index].queue_packet(&remove.encode());
    }

    /// Send 0x0A to clients that knew the corpses when the room leaves view.
    pub(crate) fn clear_corpses(&mut self, game: &mut Game, index: usize, room: u32) {
        for id in 0..self.st.combat.corpses.len() {
            if self.st.combat.corpses[id].room == Some(room) {
                self.remove_corpse_for(game, index, id);
            }
        }
    }
}

/// What the area asks the host to do after the death tail and the resurrect.
#[derive(Clone, Debug, Default)]
pub(crate) struct DeathRequests {
    /// Center host-owned paths when Death or Dead replaces the player's footprint.
    pub(crate) snap_paths: Vec<UnitId>,
    /// Ask the session to save after player death.
    pub(crate) saves: Vec<UnitId>,
    /// Request the act's town for the resurrected player.
    pub(crate) town_warps: Vec<(UnitId, i32)>,
    /// Above 15 corpses, request that the inventory host send 0x42 for a hand item and drop the
    /// removed equipment near the player.
    pub(crate) drop_all: Vec<(UnitId, Vec<Equipped>, (i32, i32))>,
    /// Killer and victim in death order.
    pub(crate) arena_kills: Vec<(UnitId, UnitId)>,
}

impl DeathRequests {
    pub(crate) fn drain_arena_kills(&mut self, units: &[Unit], game: &mut Game) {
        use crate::egress::frame::{Combatant, arena_kill_handler};

        let combatant = |id: UnitId| {
            units.get(id as usize)
                .filter(|unit| unit.kind == UNIT_PLAYER)
                .and_then(|unit| unit.client)
                .map_or(Combatant::Monster, Combatant::Player)
        };
        for (killer, victim) in self.arena_kills.drain(..) {
            arena_kill_handler(game, combatant(killer), combatant(victim));
        }
    }
}

/// Recover 75 percent of the loss. Above 0x100000 divide by 100 before multiplying by 75. Both
/// paths truncate toward zero.
pub(crate) fn corpse_experience(loss: i32) -> i32 {
    if loss > 0x10_0000 { loss / 100 * 0x4B } else { loss.wrapping_mul(0x4B) / 100 }
}

/// Towns in act order are Rogue Encampment, Lut Gholein, Kurast Docks, Pandemonium Fortress and
/// Harrogath.
pub(crate) fn town_level(act: i32) -> i32 {
    match act {
        1 => 40,
        2 => 75,
        3 => 103,
        4 => 109,
        _ => 1,
    }
}

/// Act boundaries begin at levels 1, 40, 75, 103 and 109.
pub(crate) fn act_of_level(level: i32) -> i32 {
    match level {
        ..=39 => 0,
        40..=74 => 1,
        75..=102 => 2,
        103..=108 => 3,
        _ => 4,
    }
}

impl Ctx<'_> {
    /// Create the corpse, release pets, mark the client dead and request a save before entering
    /// Dead mode. Send 0x8E before the mode update and omit 0x89.
    pub(super) fn handle_player_death(&mut self, player: UnitId) {
        self.create_dead_body(player);
        // Removing equipment or entering Dead links the owner after the body. Keep
        // an earlier link if a hit or another player update already took that slot.
        let unit = self.u(player);
        if unit.update_link == 0 && unit.room.is_some()
            && let Some(client) = unit.client
            && self.game.as_deref().is_none_or(|game| !game.clients[client].linked)
        {
            self.um(player).update_link = crate::unit_guids::next_room_link();
        }
        self.free_all_pets_by_type(player);
        self.st.combat.death.saves.push(player);
        let frame = self.now();
        let u = self.um(player);
        u.mode = pmode::DEAD;
        u.anim = AnimState::default();
        u.do_update = true;
        u.set(stat::HITPOINTS, 0);
        u.target = None;
        u.combat_queue.clear();
        self.st.combat.current_skill.remove(&player);
        self.st.combat.ranged.remove(&player);
        self.log(Event::Mode { frame, unit: player, mode: pmode::DEAD });
        // Clear periodic skill and stat events (8 and 9) and animation timers.
        self.remove_kind(player, 8);
        self.remove_kind(player, 9);
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        self.clear_player_death_effects(player);
        self.set_player_death_collision(player);
    }

    /// Both Death and Dead remove active effects before filtering the state bits.
    /// A list can contribute stats without setting a state bit, as the resistance
    /// scroll does.
    pub(super) fn clear_player_death_effects(&mut self, player: UnitId) {
        self.remove_death_stat_lists(player);
        let st = &mut *self.st;
        st.units[player as usize].states.filter_by_context(&st.rules.states, states::flag::PLR_STAY_DEATH);
    }

    /// Both Death and Dead replace the player's footprint with a 3x3 mask. The
    /// path keeps its player flag, so resurrection moves only the player footprint.
    pub(super) fn set_player_death_collision(&mut self, player: UnitId) {
        let st = &mut *self.st;
        let unit = &mut st.units[player as usize];
        if let Some(path) = unit.path.dynamic.as_mut() {
            path.set_corpse_collision_server(&mut st.map, true);
            let [x, y] = path.subtile();
            unit.pos = (i32::from(x), i32::from(y));
        } else {
            // Host-managed movement also marks the area grid at admission.
            let (x, y) = unit.pos;
            let room = st.map.room_at_near(unit.room.map(|r| r as usize), x, y);
            PLAYER_FOOTPRINT.remove(&mut st.map, room, x, y);
            st.map.add_vector(room, x, y, 3, 3, 0x8000);
            st.combat.death.snap_paths.push(player);
        }
    }

    /// Above 15 corpses drop everything. Otherwise allocate a GUID, transfer recoverable
    /// experience, equipment and gold, reset the loss and broadcast 0x8E.
    pub(super) fn create_dead_body(&mut self, player: UnitId) {
        let corpses = self.st.combat.corpses.iter().filter(|c| c.owner == player).count();
        if corpses > 0xF {
            self.drop_all_equipment_and_gold(player);
            return;
        }
        // Use the next host player GUID or one above every local player and corpse GUID.
        let shared = self.st.combat.player_guids.as_ref().map(|c| c.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let guid = shared.unwrap_or_else(|| self.next_known_player_guid());
        self.create_dead_body_with(player, guid);
    }

    /// Remove the hand item and slots 0..=12. Clearing carried gold before the drop check makes any
    /// positive amount fail, so the gold disappears without a pile.
    fn drop_all_equipment_and_gold(&mut self, player: UnitId) {
        let items: Vec<Equipped> = match self.st.combat.arms.get_mut(&player) {
            Some(arms) => [arms.weapon.take(), arms.other.take()].into_iter().flatten().collect(),
            None => Vec::new(),
        };
        let at = self.u(player).pos;
        // With the player's carried items the area clones and drops them itself
        // (`crate::item::corpse`); the request stays for a host that owns the inventory.
        if self.death_items(player, None).is_none() {
            self.st.combat.death.drop_all.push((player, items, at));
        }
        if self.st.combat.gold.insert(player, 0).unwrap_or(0) != 0 {
            self.st.combat.gold_changed.insert(player);
        }
    }

    fn next_known_player_guid(&self) -> u32 {
        self
            .st
            .units
            .iter()
            .filter(|u| u.kind == UNIT_PLAYER)
            .map(|u| u.guid)
            .chain(self.st.combat.corpses.iter().map(|c| c.guid))
            .max()
            .unwrap_or(0)
            + 1
    }

    // Bodies have player GUIDs but no slot in the live unit array. Tag their
    // callbacks on the owner so pickup can cancel one body and departure all.
    fn arm_body_poll(&mut self, owner: UnitId, guid: u32) {
        if !self.st.rules.native_d2r {
            debug_assert_ne!(guid, 0);
            let at = self.now().wrapping_add(summon::ALLY_INFO_FIRST);
            self.set_event_kind(owner, summon::EVENT_ALLY_INFO, at, guid as i32, 0);
        }
    }

    fn create_dead_body_with(&mut self, player: UnitId, guid: u32) {
        // The new body enters the room as an idle player before switching to Dead.
        // Its cross shares the owner's cells until the owner completes the death animation.
        let update_link = crate::unit_guids::next_room_link();
        let unit = self.u(player);
        let (x, y) = unit.pos;
        let room = self.st.map.room_at_near(unit.room.map(|r| r as usize), x, y);
        PLAYER_FOOTPRINT.add(&mut self.st.map, room, x, y);
        let loss = self.st.combat.exp_loss.insert(player, 0).unwrap_or(0);
        let experience = corpse_experience(loss);
        let items = match self.st.combat.arms.get_mut(&player) {
            Some(arms) => [arms.weapon.take(), arms.other.take()].into_iter().flatten().collect(),
            None => Vec::new(),
        };
        // The item loop (`crate::item::corpse` with the player's carried items). Only an area
        // without the item engine or without the player's carried client lacks it.
        if self.death_items(player, Some(guid)).is_none() && !items.is_empty() {
            self.unported(player, "cannot send corpse equipment without a carried inventory");
        }
        let gold = self.st.combat.gold.insert(player, 0).unwrap_or(0);
        if gold > 0 {
            // Create player-owned gold piles at the corpse's cell.
            self.st.combat.gold_changed.insert(player);
            self.spawn_gold_piles(player, gold);
        }
        let u = self.u(player);
        let states = corpse_states(self.st, guid);
        let name = self.st.combat.names.get(&player).cloned().unwrap_or_default();
        let corpse = Corpse {
            guid, owner: player, class: u.class_id, pos: u.pos, experience, gold, items, room: u.room, name, states,
            fresh: true, update_link, placement_mark: None, room_link: update_link, queue: Vec::new(), revealed: Vec::new(), known_viewers: 0,
        };
        let owner_guid = u.guid;
        self.st.combat.corpses.push(corpse);
        self.arm_body_poll(player, guid);
        self.st.combat.new_corpses.push((player, guid));
        let packet = crate::egress::writers::corpse_assign(true, owner_guid, guid);
        let clients: Vec<usize> = self.st.units.iter().filter_map(|u| u.client).collect();
        for client in clients {
            self.st.combat.direct.push((client, packet.clone()));
        }
    }

    /// Standalone encounters have no world in which to place the player.
    pub(crate) fn resurrect(&mut self, player: UnitId, size: usize) -> bool {
        if size != 1 {
            return false;
        }
        if self.u(player).mode != pmode::DEAD {
            return true;
        }
        let town = self.restore_for_resurrection(player);
        self.st.combat.death.town_warps.push((player, town));
        self.set_idle_mode(player);
        true
    }

    /// Restore the dead player's vitals and resolve town before changing rooms.
    pub(crate) fn restore_for_resurrection(&mut self, player: UnitId) -> i32 {
        // Reapply passive states.
        for what in skill_cast::apply_passive_skills(self.st, player) {
            self.unported(player, what);
        }
        self.reconcile_state_vitals(player);
        let u = self.u(player);
        let (life, mana, stamina) = (u.stat(stat::MAXHP), u.stat(cstat::MAXMANA), u.stat(cstat::MAXSTAMINA));
        let client = u.client;
        let u = self.um(player);
        u.set(stat::HITPOINTS, life);
        u.set(cstat::MANA, mana);
        u.set(cstat::STAMINA, stamina);
        if let Some(client) = client {
            for (id, value) in [(stat::HITPOINTS as u16, life), (cstat::MANA as u16, mana), (cstat::STAMINA as u16, stamina)] {
                if let Ok(packet) = crate::egress::writers::set_attribute(id, value as u32) {
                    self.st.combat.direct.push((client, packet));
                }
            }
        }
        // Leave the state clear but mark it for removal in the next room update.
        self.set_state(player, STATE_UNINTERRUPTABLE, true);
        self.set_state(player, STATE_UNINTERRUPTABLE, false);
        town_level(act_of_level(self.unit_level_id(player)))
    }
}

impl Area {
    /// Reapply the active skills without changing the saved fallback or switch hands.
    /// Even two unchanged Attack selections produce separate owner updates.
    pub(crate) fn reselect_after_resurrection(&mut self, game: &mut Game, client: usize, player: UnitId) {
        use crate::item::skill_select;

        let Some(loot) = self.st.loot.as_ref() else { return };
        let Some(slot) = loot.inventories.iter().position(|inv| inv.client == client) else { return };
        let hands = &loot.inventories[slot].hands;
        let selected = [(true, hands.left), (false, hands.right)].map(|(left, hand)| {
            skill_select::skill_level(&self.st, player, hand.skill, hand.owner).map(|_| (left, hand))
        });
        let guid = game.clients[client].guid;
        let previous = self.st.combat.right_skill.get(&player).copied();
        let loot = self.st.loot.as_mut().expect("live inventory");
        let mut packets = Vec::new();
        for (left, hand) in selected.into_iter().flatten() {
            loot.inventories[slot].server_select_skill(
                &loot.data.skill_rules, guid, left, hand.skill, hand.owner, &mut packets, &mut loot.unported,
            );
        }
        for packet in packets {
            game.clients[client].queue_packet(&packet);
        }
        if skill_select::apply_selection(&mut self.st, client) {
            if let Some(vitals) = game.clients[client].unit.as_mut() {
                vitals.no_mana_regen = false;
            }
            self.init_right_aura(Some(game), player, previous);
        }
    }
}
