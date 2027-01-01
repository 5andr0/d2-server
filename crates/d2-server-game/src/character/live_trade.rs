//! Run player trades through `paired_trade` with one seat per client index. The area checks
//! interaction range and corpses. Keep seat interactions synchronized with inventories so item
//! movement observes trade restrictions. Trade timers use player event 13 and the 40 ms frame
//! clock.
//!
//! [`CarriedTrade`] saves inventory copies, mirrors offers on the partner's grid, checks transfers
//! and restores items on cancellation. Carried gold changes reach clients through frame attribute
//! updates. Excess trade gold can drop in piles.
//!
//! Button requests also handle stash balances, cube closure and transmutation.

use crate::{
    egress::frame::Game,
    multi_peer::PeerReply,
};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{LiveWorld, Slot, live_world_cmds::LiveHotkeys};
use crate::{
    character::paired_trade::{DEFAULT_TICK_ORIGIN, PairedTrade, TradeItems, Trader},
    item::{
        ground::Loot,
        pickable::{Pickable, check_if_pickable},
        pickup::Picker,
        trade::{TradeGate, TradeRequest},
    },
    monster::live::{Area, stat},
};

/// Unit types used to distinguish interaction targets.
const UNIT_PLAYER: u8 = 0;
const UNIT_OBJECT: u8 = 2;
const UNIT_ITEM: u8 = 4;
/// Milliseconds per live frame.
const FRAME_MILLIS: u64 = 40;
/// Object class required for stash transactions.
const STASH_CLASS: i32 = 0x10b;
/// Stash cap and carried gold allowance per level.
const STASH_GOLD_LIMIT: i32 = 2_500_000;
const GOLD_PER_LEVEL: i32 = 10_000;
/// Native bank transfers use size-adjusted unit distance.
const STASH_GOLD_MAX_DISTANCE: i32 = 50;
/// Sound played when withdrawal fails.
const SOUND_WITHDRAW_REFUSED: u16 = 0x13;

/// A new trade state for the live world's seats.
pub(super) fn new_trade() -> PairedTrade {
    PairedTrade::with_seats(DEFAULT_TICK_ORIGIN, 0)
}

/// The placed players by client index as the trade code reads them.
fn traders<'a>(
    slots: &[Option<Slot>],
    game: &'a Game,
    area: &Area,
    acts: &[Option<super::live_world_act::ActSlot>; 5],
    client_acts: &[u8],
) -> Vec<Option<Trader<'a>>> {
    let loot = area.st.loot.as_ref();
    (0..slots.len())
        .map(|index| {
            let slot = slots[index].as_ref()?;
            let unit = area.st.units.iter().find(|unit| unit.client == Some(index))?;
            let client = game.clients.get(index)?;
            let room = slot.walker.path.room?;
            let act = client_acts.get(index).copied().unwrap_or(0);
            let world = &acts[usize::from(act)].as_ref()?.world;
            let local_room = world.local_room(room)?;
            let inventory = loot.and_then(|loot| loot.inventories.iter().find(|inventory| inventory.client == index));
            let other_interaction = inventory.and_then(|inventory| inventory.interact).is_some_and(|(kind, _)| kind != UNIT_PLAYER);
            let hand_item = inventory.is_some_and(|inventory| inventory.hand_item().is_some());
            // The world's waypoint interaction (`World::interact`, the 0x63 list).
            let waypoint = world.interact.get(index).copied().flatten().is_some();
            let cutscene = slot.cutscene_pending
                || area
                    .quests()
                    .and_then(|q| q.player_by_client(index).map(|p| q.players[p].cutscene_pending))
                    .unwrap_or(false);
            Some(Trader {
                peer: slot.peer,
                unit_id: client.guid,
                name: &client.char_name,
                level: unit.stat(stat::LEVEL) as u32,
                saved_gold: inventory.map_or(0, |inventory| inventory.gold) as u32,
                position: [unit.pos.0 as u16, unit.pos.1 as u16],
                area: world.rooms[local_room].level as u8,
                busy: other_interaction || waypoint || hand_item || cutscene,
            })
        })
        .collect()
}

impl LiveWorld {
    /// Reset trade acceptance time when a new player occupies `index`.
    pub(super) fn admit_trade(&mut self, index: usize) {
        let guid = self.game.clients[index].guid;
        self.trade.admit(index, guid);
    }

    /// The seat interactions from the item handlers' `Inventory::interact`.
    fn sync_trade_interactions(&mut self) {
        self.trade.classic_completed = self.area.quests().is_some_and(crate::quest::a4q2::is_classic_game_completed);
        for index in 0..self.slots.len() {
            let interaction = self
                .area
                .st
                .loot
                .as_ref()
                .and_then(|loot| loot.inventories.iter().find(|inventory| inventory.client == index))
                .and_then(|inventory| inventory.interact)
                .and_then(|(kind, guid)| (kind == UNIT_PLAYER).then_some(guid));
            self.trade.set_interaction(index, interaction);
        }
    }

    /// Read the current interactions, process one trade action with carried items, then apply
    /// interactions, gold and item stats. Preserve the position of direct item messages among
    /// replies.
    fn with_trade(&mut self, run: impl FnOnce(&mut PairedTrade, &[Option<Trader<'_>>], &mut Vec<PeerReply>, &mut dyn TradeItems)) {
        self.sync_trade_interactions();
        let pickers: Vec<Option<Picker>> = (0..self.slots.len())
            .map(|index| self.slots[index].as_ref().and_then(|_| self.area.picker(&self.game, index)).map(|(_, picker)| picker))
            .collect();
        let guids: Vec<u32> = (0..self.slots.len()).map(|index| self.game.clients.get(index).map_or(0, |client| client.guid)).collect();
        let mut replies = Vec::new();
        let (changed, direct, refreshes) = {
            let traders = traders(&self.slots, &self.game, &self.area, &self.acts, &self.client_acts);
            let mut items = CarriedTrade {
                loot: self.area.st.loot.as_mut(),
                slots: &mut self.slots,
                map: &mut self.area.st.map,
                guids,
                pickers,
                changed: false,
                direct: Vec::new(),
                refreshes: Vec::new(),
            };
            run(&mut self.trade, &traders, &mut replies, &mut items);
            (items.changed, items.direct, items.refreshes)
        };
        // The room visits newer links first. Preserve the trade's refresh order
        // before the frame collects any remaining dirty players in unit order.
        for seat in refreshes {
            crate::egress::frame::link_unit(&mut self.game, seat);
        }
        replies.extend(self.trade.take_departure_replies());
        for index in 0..self.slots.len() {
            if self.slots[index].is_none() {
                continue;
            }
            let interaction = self.trade.interaction(index);
            let gold = self.trade.take_gold(index);
            let Some(loot) = self.area.st.loot.as_mut() else { continue };
            let inventory = loot.inventory(index);
            match interaction {
                Some(guid) => inventory.interact = Some((UNIT_PLAYER, guid)),
                None if inventory.interact.is_some_and(|(kind, _)| kind == UNIT_PLAYER) => inventory.interact = None,
                None => {}
            }
            if let Some(gold) = gold {
                inventory.gold = gold as i32;
            }
        }
        if changed {
            self.sync_trade_items();
        }
        let mut direct = direct.into_iter().peekable();
        for (at, reply) in replies.into_iter().enumerate() {
            while let Some((_, client, packet)) = direct.next_if(|(mark, _, _)| *mark <= at) {
                self.queue_trade_item_packet(client, &packet);
            }
            let to = self.slots.iter().position(|slot| slot.as_ref().is_some_and(|slot| slot.peer.connection == reply.to));
            if let Some(index) = to {
                self.game.clients[index].queue_packet(&reply.message.encode());
            }
        }
        for (_, client, packet) in direct {
            self.queue_trade_item_packet(client, &packet);
        }
    }

    /// Depleting a book or scroll can also switch a selected hand back to Attack.
    fn queue_trade_item_packet(&mut self, client: usize, packet: &[u8]) {
        self.game.clients[client].queue_packet(packet);
        if packet.first() == Some(&0x23) && crate::item::skill_select::apply_selection(&mut self.area.st, client) {
            if let Some(vitals) = self.game.clients[client].unit.as_mut() {
                vitals.no_mana_regen = false;
            }
        }
    }

    /// Recompute item stats, combat equipment and quest-visible items after removal, restoration or transfer.
    fn sync_trade_items(&mut self) {
        let before: Vec<_> = self
            .area
            .st
            .units
            .iter()
            .filter(|unit| unit.client.is_some())
            .map(|unit| (unit.id, unit.item_stats.clone()))
            .collect();
        crate::item::stats::sync_players(&mut self.area.st, &self.game);
        for (unit, prev) in before {
            crate::monster::live::combat::item_bridge::sync_arms(&mut self.area.st, unit);
            self.area.with_game_ctx(Some(&mut self.game), |ctx| ctx.sync_item_auras(unit, &prev));
        }
        crate::monster::live::quest_hooks::sync_quest_items(&mut self.area.st);
    }

    /// Snapshot trade state for each client before handling an item command.
    fn sync_trade_gates(&mut self) {
        self.sync_cutscene_flags();
        self.sync_trade_interactions();
        let classic_completed = self.trade.classic_completed;
        let gates: Vec<_> = {
            let traders = traders(&self.slots, &self.game, &self.area, &self.acts, &self.client_acts);
            (0..self.slots.len()).map(|index| self.trade.gate(index, &traders)).collect()
        };
        let difficulty = self.difficulty;
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        for (index, gate) in gates.into_iter().enumerate() {
            if self.slots[index].is_none() {
                continue;
            }
            loot.inventory(index).trade.gate = TradeGate {
                partner: gate.partner,
                partner_copy: gate.partner_copy,
                classic_completed,
                settling: gate.settling,
                state: gate.state,
                difficulty,
            };
        }
    }

    /// Apply the client's trade validation and offer changes in item command order.
    fn trade_requests(&mut self, index: usize) {
        let requests = match self.area.st.loot.as_mut() {
            Some(loot) => std::mem::take(&mut loot.inventory(index).trade.requests),
            None => return,
        };
        let game_frame = self.game.frame;
        for request in requests {
            match request {
                TradeRequest::Initiate => self.with_trade(|trade, traders, replies, _| trade.initiate(index, game_frame, traders, replies)),
                TradeRequest::PickupReplies(packets) => {
                    for packet in packets {
                        self.queue_trade_item_packet(index, &packet);
                    }
                }
                TradeRequest::Add(guid) => self.with_trade(|trade, traders, replies, items| trade.add_item(index, guid, game_frame, traders, replies, items)),
                TradeRequest::Transfer(guid) => self.with_trade(|trade, traders, replies, items| trade.transfer(index, guid, traders, replies, items)),
            }
        }
    }

    /// The item commands of `index` (0x18, 0x19, 0x1A to 0x1E, 0x60) with the trade's reads before
    /// and its requests after.
    pub(super) fn move_trade_item(&mut self, index: usize, packet: &[u8]) {
        self.sync_trade_gates();
        // The current act owns object interactions. Resolve them for this command so
        // closing the stash immediately revokes access without a second stored target.
        let act = self.client_act(index);
        let world = &self.act_slot(act).world;
        let object = world.interact_info(index);
        if matches!(packet.first(), Some(0x19 | 0x1C..=0x1E)) && object.is_some_and(|guid| world.object(guid).is_none()) {
            self.act_slot_mut(act).world.clear_interact_info(index);
            return;
        }
        self.area.move_item_with_object(&mut self.game, index, packet, object.is_some());
        self.trade_requests(index);
    }

    /// Process trade attempts queued by a 0x16 player interaction.
    pub(super) fn start_trades(&mut self) {
        let starts = std::mem::take(&mut self.area.trade_starts);
        if starts.is_empty() {
            return;
        }
        for (index, guid) in starts {
            self.with_trade(|trade, traders, replies, _| trade.start(index, guid, traders, replies));
        }
    }

    /// Resolve the player's act-local object before the inventory interaction.
    pub(super) fn interaction_target(&self, index: usize) -> Option<(u8, u32)> {
        let act = self.client_act(index);
        self.act_slot(act).world.interact_info(index).map(|guid| (UNIT_OBJECT, guid)).or_else(|| {
            self.area
                .st
                .loot
                .as_ref()
                .and_then(|loot| loot.inventories.iter().find(|inventory| inventory.client == index))
                .and_then(|inventory| inventory.interact)
        })
    }

    /// Handle 0x4F before the next frame. The button precedes the gold amount, high word first.
    /// Stash buttons require an object and cube buttons require an item.
    pub(super) fn click_button(&mut self, index: usize, packet: &[u8]) {
        let half = |at: usize| u32::from(u16::from_le_bytes([packet[at], packet[at + 1]]));
        let button = half(1) as u16;
        let gold = half(5) | (half(3) << 16);
        if let Some((kind, guid)) = self.interaction_target(index) {
            match button {
                0x12..=0x14 => {
                    if kind == UNIT_OBJECT {
                        self.stash_gold(index, button, gold as i32, guid);
                    }
                    return;
                }
                0x17 if kind == UNIT_ITEM => {
                    self.cube_close(index);
                    return;
                }
                0x18 if kind == UNIT_ITEM => {
                    self.cube_transmute(index);
                    return;
                }
                0x17..=0x18 => return,
                _ if kind != UNIT_PLAYER => {
                    self.game.clients[index].queue_packet(&ServerMessage::TradeAction(s2c::TradeAction { action: 0x0d }).encode());
                    return;
                }
                _ => {}
            }
        }
        let frame = self.game.frame.wrapping_add(1);
        self.with_trade(|trade, traders, replies, items| trade.click_button_with(index, button, gold, frame, traders, replies, items));
    }

    /// Require both the stash and the player to be in town, including on close.
    /// Only native withdrawals and deposits also require a nearby stash.
    fn stash_gold(&mut self, index: usize, button: u16, amount: i32, guid: u32) {
        let act = self.client_act(index);
        let (object_class, stash_in_town, object_room, object_pos, width) = {
            let world = &self.act_slot(act).world;
            let Some(object) = world.object(guid) else { return };
            let in_town = world.rooms.get(object.room).is_some_and(|room| room.level == world.town_level);
            (object.class, in_town, object.room, object.position, object.shape.size[0])
        };
        if object_class != STASH_CLASS {
            return;
        }
        let Some(unit) = self.area.st.units.iter().find(|unit| unit.client == Some(index)) else { return };
        let Some(unit_room) = unit.room else {
            return;
        };
        let map = &self.area.st.map;
        let Some(room) = map.room_at_near(Some(unit_room as usize), unit.pos.0, unit.pos.1) else {
            return;
        };
        if !map.room_in_town(Some(room)) || !stash_in_town {
            return;
        }
        if self.area.st.rules.native_d2r && matches!(button, 0x13 | 0x14) {
            let world = &self.act_slot(act).world;
            let Some(local) = world.local_room(room) else {
                return;
            };
            if !stash_gold_reachable(local, &world.near(local), unit.pos, object_room, object_pos, width) {
                return;
            }
        }
        let level = unit.stat(stat::LEVEL);
        let bank = unit.base_stats().get(&super::STAT_GOLDBANK).copied().unwrap_or(0);
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let gold = loot.inventory(index).gold;
        let gold_limit = level.wrapping_mul(GOLD_PER_LEVEL);
        let change = |current: i32, difference: i32, limit: i32| {
            let total = current.wrapping_add(difference);
            if total < 0 || total > limit { 0 } else { total }
        };
        let (new_gold, new_bank) = match button {
            0x12 => {
                // Clear the stash interaction before rebuilding book and scroll skill quantities.
                if let Some(slot) = self.act_slot_mut(act).world.interact.get_mut(index) {
                    *slot = None;
                }
                self.rebuild_book_quantities(index);
                return;
            }
            0x13 if amount > 0 && amount <= bank => {
                if gold.wrapping_add(amount) > gold_limit {
                    loot.inventory(index).set_owner_sound(SOUND_WITHDRAW_REFUSED);
                    return;
                }
                // Credit the withdrawal directly when it fits the carried gold limit.
                (change(gold, amount, gold_limit), change(bank, -amount, STASH_GOLD_LIMIT))
            }
            0x14 if amount > 0 && amount <= gold => {
                if bank.wrapping_add(amount) > STASH_GOLD_LIMIT {
                    if bank >= STASH_GOLD_LIMIT {
                        return;
                    }
                    (change(gold, bank - STASH_GOLD_LIMIT, gold_limit), change(bank, STASH_GOLD_LIMIT - bank, STASH_GOLD_LIMIT))
                } else {
                    (change(gold, -amount, gold_limit), change(bank, amount, STASH_GOLD_LIMIT))
                }
            }
            _ => return,
        };
        loot.inventory(index).gold = new_gold;
        if new_bank != bank {
            self.add_unit_stat(index, super::STAT_GOLDBANK, new_bank.wrapping_sub(bank));
        }
    }

    /// Button 0x17 clears the cube interaction and rebuilds book and scroll quantities.
    pub(super) fn cube_close(&mut self, index: usize) {
        if let Some(loot) = self.area.st.loot.as_mut() {
            let inventory = loot.inventory(index);
            if inventory.interact.is_some_and(|(kind, _)| kind == UNIT_ITEM) {
                inventory.interact = None;
            }
        }
        self.rebuild_book_quantities(index);
    }

    /// Send 0x22 messages immediately when rebuilding book and scroll quantities.
    fn rebuild_book_quantities(&mut self, index: usize) {
        let guid = self.game.clients[index].guid;
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let data = std::sync::Arc::clone(&loot.data);
        let mut unported = Vec::new();
        let inventory = loot.inventory(index);
        inventory.rebuild_book_scroll_skill_quantities(&data.tables, &data.skill_rules, guid, &mut unported);
        let direct = std::mem::take(&mut inventory.direct);
        loot.unported.extend(unported);
        for packet in direct {
            self.game.clients[index].queue_packet(&packet);
        }
    }

    /// Transmute with button 0x18. Apply portal and quest results before the room update.
    pub(super) fn cube_transmute(&mut self, index: usize) {
        let act = self.client_act(index);
        let mut portal_spawns = Vec::new();
        let Some(result) = ({
            let world = &mut self.acts[usize::from(act)].as_mut().expect("client act loaded").world;
            self.area.cube_transmute_with(&mut self.game, index, &mut |output, area, game| {
                crate::world::object_effects::cube_portal_output(world, area, game, index, output, &mut portal_spawns)
            })
        }) else {
            return;
        };
        if !portal_spawns.is_empty() {
            let player_count = self.slots.iter().flatten().count();
            let act_slot = self.acts[usize::from(act)].as_mut().expect("client act loaded");
            let mut err = None;
            super::hand_spawns_for_act(
                act_slot,
                &mut self.area,
                &mut self.game,
                &portal_spawns,
                player_count,
                &mut err,
            );
            if let Some(error) = err {
                eprintln!("live world: cube portal spawn handoff failed: {error}");
            }
        }
        let world = &mut self.acts[usize::from(act)].as_mut().expect("client act loaded").world;
        if let Err(error) = crate::world::object_effects::handle_cube_quest_hooks(
            world,
            &mut self.area,
            &mut self.game,
            index,
            &result.quest_hooks,
        ) {
            eprintln!("live world: cube quest hooks failed: {error}");
        }
        crate::world::host::flush_object_updates(world, &mut self.game);
    }

    /// Run this frame's player event 13 timers using the current frame time.
    pub(super) fn trade_timers(&mut self, frame: u32) {
        self.trade.sample_clock(u64::from(frame) * FRAME_MILLIS);
        self.trade.note_frame(frame);
        if self.trade.has_timers() {
            // A timed cancellation can reload both inventories before the area
            // advances its item clock for this frame.
            if let Some(loot) = self.area.st.loot.as_mut() {
                loot.current_frame = frame;
            }
            self.with_trade(|trade, traders, replies, items| trade.advance_with(frame, traders, replies, items));
        }
    }

    /// Abort the departing client's trade and notify its partner.
    pub(super) fn abort_trade(&mut self, index: usize) {
        self.with_trade(|trade, traders, _, items| trade.depart_with(index, traders, items));
    }
}

/// The carried items of the trade's seats (`crate::item::trade`): the seat is the client index.
struct CarriedTrade<'a> {
    loot: Option<&'a mut Loot>,
    slots: &'a mut [Option<Slot>],
    /// Collision map for placing overflow gold piles.
    map: &'a mut crate::path::CollisionMap,
    /// Player GUIDs for outgoing removals and incoming item skills.
    guids: Vec<u32>,
    /// Pickup checks for each player receiving an offer.
    pickers: Vec<Option<Picker>>,
    /// Carried items moved: the item stats and the arms follow.
    changed: bool,
    /// The owner's direct item messages with the reply count before them.
    direct: Vec<(usize, usize, Vec<u8>)>,
    /// Room links requested while the traders borrow the client list.
    refreshes: Vec<usize>,
}

/// Native rollback recreates each root with a fresh ID. Follow only the
/// explicit replacements, even when several items grant the same skill.
fn restore_items(loot: &mut Loot, seat: usize, owner: u32, hotkeys: Option<&mut LiveHotkeys>) {
    let replaced = loot.restore_trade_items(seat, owner);
    if replaced.is_empty() {
        return;
    }
    let rebind = |guid: &mut u32| {
        if let Some(&(_, new)) = replaced.iter().find(|&&(old, _)| old == *guid) {
            *guid = new;
        }
    };
    if let Some(hotkeys) = hotkeys {
        for key in &mut hotkeys.slots {
            rebind(&mut key.item_guid);
        }
    }
    let hands = &mut loot.inventory(seat).hands;
    for hand in [&mut hands.left, &mut hands.right, &mut hands.left_data, &mut hands.right_data, &mut hands.switch_left, &mut hands.switch_right] {
        rebind(&mut hand.owner);
    }
    if let Some((left, right)) = &mut hands.pending_switch {
        rebind(&mut left.owner);
        rebind(&mut right.owner);
    }
}

impl CarriedTrade<'_> {
    /// The partner may not have issued an item command yet. Bind the receiving player
    /// and send the mirror's immediate replies before any trade actions it triggers.
    fn update_mirror<T: Default>(&mut self, partner: usize, update: impl FnOnce(&mut Loot) -> T) -> T {
        let Some(loot) = self.loot.as_deref_mut() else { return T::default() };
        let inventory = loot.inventory(partner);
        inventory.player_guid = self.guids[partner];
        let before = inventory.direct.len();
        let updated = update(loot);
        for packet in loot.inventory(partner).direct.drain(before..) {
            self.direct.push((0, partner, packet));
        }
        updated
    }
}

impl TradeItems for CarriedTrade<'_> {
    fn backup(&mut self, seat: usize) {
        if let Some(loot) = self.loot.as_deref_mut() {
            loot.backup_trade_items(seat);
        }
    }

    fn refresh_inventory(&mut self, seat: usize) {
        if let Some(loot) = self.loot.as_deref_mut() {
            loot.inventory(seat).refresh = true;
            self.refreshes.push(seat);
        }
    }

    fn restore(&mut self, seat: usize, at_reply: usize) {
        if let Some(loot) = self.loot.as_deref_mut() {
            let hotkeys = self.slots.get_mut(seat).and_then(Option::as_mut).map(|slot| &mut slot.hotkeys);
            restore_items(loot, seat, self.guids.get(seat).copied().unwrap_or(0), hotkeys);
            self.changed = true;
            for packet in std::mem::take(&mut loot.inventory(seat).direct) {
                self.direct.push((at_reply, seat, packet));
            }
        }
    }

    fn rebuild_book_quantities(&mut self, seat: usize, at_reply: usize) {
        let Some(loot) = self.loot.as_deref_mut() else { return };
        let data = std::sync::Arc::clone(&loot.data);
        let guid = self.guids.get(seat).copied().unwrap_or(0);
        let mut unported = Vec::new();
        let inventory = loot.inventory(seat);
        inventory.rebuild_book_scroll_skill_quantities(&data.tables, &data.skill_rules, guid, &mut unported);
        let direct = std::mem::take(&mut inventory.direct);
        loot.unported.extend(unported);
        for packet in direct {
            self.direct.push((at_reply, seat, packet));
        }
    }

    fn free(&mut self, seat: usize) {
        if let Some(loot) = self.loot.as_deref_mut() {
            loot.free_trade_items(seat);
        }
    }

    fn can_be_traded(&mut self, a: usize, b: usize) -> Result<(), bool> {
        match self.loot.as_deref_mut() {
            Some(loot) => loot.can_items_be_traded(a, b),
            None => Ok(()),
        }
    }

    fn offer_pickable(&mut self, owner: usize, receiver: usize) -> bool {
        let Some(loot) = self.loot.as_deref_mut() else { return true };
        let Some(picker) = self.pickers.get(receiver).cloned().flatten() else { return false };
        let data = std::sync::Arc::clone(&loot.data);
        let carried = loot.inventory(receiver).items.clone();
        let corpse_items: Vec<Vec<crate::item::generate::Item>> =
            loot.corpses.iter().filter(|c| c.owner_client == receiver).map(|c| c.inventory.items.clone()).collect();
        let corpse_refs: Vec<&[crate::item::generate::Item]> = corpse_items.iter().map(Vec::as_slice).collect();
        loot.offer_pickable(owner, |item| {
            check_if_pickable(&data.tables, item, &carried, &picker.quest_record, &corpse_refs) != Pickable::No
        })
    }

    fn move_offer(&mut self, src: usize, dst: usize, at_reply: usize) -> bool {
        let Some(loot) = self.loot.as_deref_mut() else { return true };
        self.changed = true;
        let moved = loot.move_trade_offer(src, dst, self.guids[src], self.guids[dst]);
        for client in [src, dst] {
            for packet in std::mem::take(&mut loot.inventory(client).direct) {
                self.direct.push((at_reply, client, packet));
            }
        }
        moved
    }

    fn add_clone(&mut self, seat: usize, partner: usize, guid: u32) -> bool {
        self.update_mirror(partner, |loot| loot.add_trade_clone(seat, partner, guid)).is_some()
    }

    fn take_clone(&mut self, seat: usize, partner: usize, guid: u32) {
        self.update_mirror(partner, |loot| loot.take_trade_clone(seat, partner, guid));
    }

    fn has_pending_updates(&self, seat: usize) -> bool {
        let Some(loot) = self.loot.as_deref() else { return false };
        loot.inventories
            .iter()
            .find(|inventory| inventory.client == seat)
            .is_some_and(|inventory| inventory.updates.iter().any(|(guid, _)| inventory.items.iter().any(|item| item.guid == *guid)))
    }

    fn drop_gold_overflow(&mut self, seat: usize, amount: u32) {
        let Some(loot) = self.loot.as_deref_mut() else { return };
        let Some(picker) = self.pickers.get(seat).and_then(|picker| picker.as_ref()) else { return };
        let Some(room) = picker.room else { return };
        if amount > 0 {
            loot.spawn_gold_piles(self.map, picker.pos, room, picker.expansion, amount as i32);
        }
    }
}

#[test]
fn native_trade_reset_and_cancel_keep_skill_owners_on_rejoin() {
    use crate::character::{live_world::LiveSave, native_items, native_write::write_native, save_file::SavedHands};
    use crate::item::skill_select::Hand;
    use d2_save::d2r::D2rSave;

    let (mut loot, save, tables) = native_items::tests::trade_binding_fixture();
    native_items::load(&save, &tables).unwrap().restore_player(&mut loot, 0, 0, 1).unwrap();
    let inv = loot.inventory(0);
    let mut image = [0; 64];
    image[..12].copy_from_slice(&[54, 0, 2, 0, 54, 0x80, 1, 0, 40, 0, 0, 0]);
    let mut hotkeys = LiveHotkeys::from_saved_image(&image, Some(&inv.items));
    inv.hands.right = Hand { skill: 54, owner: inv.items[1].guid };
    inv.hands.switch_left = Hand { skill: 54, owner: inv.items[0].guid };
    loot.backup_trade_items(0);
    // A failed exchange resets the display but keeps the backup until cancellation.
    for _ in 0..2 {
        let old = loot.inventory(0).items[1].guid;
        loot.inventory(0).items.reverse();
        restore_items(&mut loot, 0, 1, Some(&mut hotkeys));
        let inv = loot.inventory(0);
        assert_ne!(inv.items[1].guid, old);
        assert_eq!(inv.hands.right.owner, inv.items[1].guid);
        assert_eq!(inv.hands.switch_left.owner, inv.items[0].guid);
        assert_eq!(hotkeys.to_saved_image(inv.trade.native_backup.as_ref().unwrap()), Some(image));
    }
    loot.free_trade_items(0);
    let inv = loot.inventory(0);
    let guids = super::live_world_cmds::carried_guids(&inv.items).collect::<Vec<_>>();
    let live = LiveSave {
        hands: Some(SavedHands::capture(&inv.hands, &guids)),
        hotkeys: hotkeys.to_saved_image(&inv.items),
        ..Default::default()
    };
    let bytes = write_native(&save, &LiveSave::default(), &live, 0, &tables).unwrap();
    let parsed = D2rSave::parse_native(&bytes, &tables).unwrap();
    let header = &parsed.head.header;
    assert_eq!(header.skill_keys[0].key, 2);
    assert_eq!(header.skill_keys[1].key, 1);
    assert_eq!(header.skill_keys[2].key, 0);
    assert_eq!(header.selected_skills[1].item_index, 2);
    assert_eq!(header.selected_skills[2].item_index, 1);
    let mut fresh = Loot::new(std::sync::Arc::clone(&loot.data), 93);
    native_items::load(&parsed, &tables).unwrap().restore_player(&mut fresh, 0, 0, 1).unwrap();
    let items = &fresh.inventory(0).items;
    let mut keys = [0; 64];
    for (row, key) in keys.chunks_exact_mut(4).zip(&header.skill_keys) {
        row[..2].copy_from_slice(&key.skill.to_le_bytes());
        row[2..].copy_from_slice(&key.key.to_le_bytes());
    }
    let rejoined = LiveHotkeys::from_saved_image(&keys, Some(items));
    assert_eq!(rejoined.slots[0].item_guid, items[1].guid);
    assert_eq!(rejoined.slots[1].item_guid, items[0].guid);
}

fn stash_gold_reachable(
    local_room: usize, near_rooms: &[usize], unit_pos: (i32, i32), object_room: usize, [x, y]: [i32; 2], width: i32,
) -> bool {
    (local_room == object_room || near_rooms.contains(&object_room))
        && crate::monster::live::distance_between((unit_pos, super::PLAYER_SIZE), ((x, y), width)) <= STASH_GOLD_MAX_DISTANCE
}

#[test]
fn stash_gold_reachability_enforces_room_adjacency_and_distance_50() {
    let reachable = |room, pos, width| stash_gold_reachable(1, &[2, 3], pos, room, [100, 100], width);
    assert!(reachable(1, (127, 100), 2));
    assert!(!reachable(1, (128, 100), 2));
    assert!(reachable(1, (128, 100), 4));
    assert!(reachable(2, (119, 118), 2));
    assert!(!reachable(2, (119, 119), 2));
    assert!(!reachable(4, (100, 100), 2));
}

#[test]
fn live_stash_gold_checks_native_range_and_requires_town_to_close() {
    use crate::{
        character::native_load::{
            NativeAdmission, NativeTables,
            tests::{initialized_warlock, native_paths},
        },
        data_source::DataRoot,
        multi_peer::{ConnectionId, Peer, PeerIdentity},
        save_transfer::UploadGameSpec,
        session::{ApplicationLoad, egress_frames::queue_load_into},
    };
    use std::num::NonZeroU32;

    let make_button = |button: u16, gold: u32| -> [u8; 7] {
        let mut pkt = [0u8; 7];
        pkt[0] = 0x4f;
        pkt[1..3].copy_from_slice(&button.to_le_bytes());
        pkt[3..5].copy_from_slice(&((gold >> 16) as u16).to_le_bytes());
        pkt[5..7].copy_from_slice(&(gold as u16).to_le_bytes());
        pkt
    };

    for path in native_paths() {
        let root = DataRoot::native_d2r(path);
        root.share_reads();
        let mut source = root.open(true).unwrap();
        if source.data_build().unwrap() != Some(95032) {
            continue;
        }
        let tables = NativeTables::read(&mut source).unwrap();
        let mut save = initialized_warlock();
        // Leave space for deposits. The stock fixture starts with a full bank.
        save.stats.stats.iter_mut().find(|stat| stat.id == super::STAT_GOLDBANK as u16).unwrap().value = Some(1_000);
        let name = save.name();
        let game = UploadGameSpec { char_name: &name, expansion: true, hardcore: true, difficulty: 0, ladder: false, is_bnet: false };
        let bytes = save.encode_native(tables.save_tables()).unwrap();
        let mut admission = NativeAdmission::from_network_save(&bytes, &game, 3, &tables).unwrap().unwrap();
        let ApplicationLoad::ReadyGrouped(load) = admission.load_for_peer(NonZeroU32::MIN).unwrap() else { panic!("native load") };
        let player = admission.live_player(NonZeroU32::MIN).unwrap();
        let mut world = LiveWorld::create(&root, &player, 1).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world.admit(peer, player.client.clone(), &player, &load, admission.load_priming_at(), &queue_load_into).unwrap();
        world.game.clients[0].connection_state = super::STATE_IN_GAME;
        world.frame(1, Default::default()).unwrap();

        let (stash_guid, stash_room, stash_pos, width, far_town_room, adj_town_room) = {
            let act = &world.act_slot(0).world;
            let object = act.objects.iter().find(|o| o.class == STASH_CLASS).expect("town stash");
            let near = act.near(object.room);
            let adj = near.iter().copied().find(|&r| r != object.room && act.rooms[r].level == act.town_level);
            let far = act
                .rooms
                .iter()
                .enumerate()
                .find(|&(r, room)| room.level == act.town_level && r != object.room && !near.contains(&r))
                .map(|(r, _)| r);
            (object.guid, object.room, object.position, object.shape.size[0], far, adj)
        };
        let stash_global_room = world.area.st.map.room_at_near(None, stash_pos[0], stash_pos[1]).expect("stash room") as u32;
        world.act_slot_mut(0).world.interact.resize(1, None);
        world.act_slot_mut(0).world.interact[0] = Some(stash_guid);
        world.area.st.loot.as_mut().unwrap().inventory(0).gold = 500;
        let bank = |w: &LiveWorld| {
            w.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().base_stats().get(&super::STAT_GOLDBANK).copied().unwrap_or(0)
        };
        let carried = |w: &mut LiveWorld| w.area.st.loot.as_mut().unwrap().inventory(0).gold;
        let start_bank = bank(&world);
        assert_eq!(start_bank, 1_000);

        // Within range in the stash's town room: deposit and withdraw succeed.
        {
            let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
            unit.room = Some(stash_global_room);
            unit.pos = (stash_pos[0] + 2, stash_pos[1]);
        }
        world.click_button(0, &make_button(0x14, 100));
        assert_eq!(carried(&mut world), 400);
        assert_eq!(bank(&world), start_bank + 100);
        world.click_button(0, &make_button(0x13, 50));
        assert_eq!(carried(&mut world), 450);
        assert_eq!(bank(&world), start_bank + 50);

        // Within range in an adjacent town room (if map provides one): deposit succeeds.
        if let Some(adj_local) = adj_town_room {
            let adj_room = &world.act_slot(0).world.rooms[adj_local];
            let adj_pos = (adj_room.origin[0] * 5 + adj_room.size[0] * 5 / 2, adj_room.origin[1] * 5 + adj_room.size[1] * 5 / 2);
            if let Some(adj_global) = world.area.st.map.room_at_near(None, adj_pos.0, adj_pos.1) {
                if stash_gold_reachable(adj_local, &world.act_slot(0).world.near(adj_local), adj_pos, stash_room, stash_pos, width) {
                    let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
                    unit.room = Some(adj_global as u32);
                    unit.pos = adj_pos;
                    world.click_button(0, &make_button(0x14, 25));
                    assert_eq!(carried(&mut world), 425);
                    assert_eq!(bank(&world), start_bank + 75);
                }
            }
        }

        // Use the same town tile for both rulesets, just beyond the native distance limit.
        let (c_before, b_before) = (carried(&mut world), bank(&world));
        let offset = 27 + width / 2;
        let (room, pos) = [(offset, 0), (-offset, 0), (0, offset), (0, -offset)]
            .into_iter()
            .find_map(|(dx, dy)| {
                let pos = (stash_pos[0] + dx, stash_pos[1] + dy);
                let map = &world.area.st.map;
                let room = map.room_at_near(Some(stash_global_room as usize), pos.0, pos.1)?;
                map.room_in_town(Some(room)).then_some((room, pos))
            })
            .expect("town tile outside the stash radius");
        {
            let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
            unit.room = Some(room as u32);
            unit.pos = pos;
        }
        for button in [0x14, 0x13] {
            world.click_button(0, &make_button(button, 50));
            assert_eq!((carried(&mut world), bank(&world)), (c_before, b_before));
        }
        world.area.st.rules.native_d2r = false;
        world.click_button(0, &make_button(0x14, 50));
        assert_eq!((carried(&mut world), bank(&world)), (c_before - 50, b_before + 50));
        world.click_button(0, &make_button(0x13, 50));
        assert_eq!((carried(&mut world), bank(&world)), (c_before, b_before));
        world.area.st.rules.native_d2r = true;

        // Non-adjacent town room: deposit and withdraw are refused without altering gold.
        if let Some(far_local) = far_town_room {
            let far_room = &world.act_slot(0).world.rooms[far_local];
            let far_pos = (far_room.origin[0] * 5 + far_room.size[0] * 5 / 2, far_room.origin[1] * 5 + far_room.size[1] * 5 / 2);
            if let Some(far_global) = world.area.st.map.room_at_near(None, far_pos.0, far_pos.1) {
                let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
                unit.room = Some(far_global as u32);
                unit.pos = far_pos;
                world.click_button(0, &make_button(0x14, 50));
                assert_eq!((carried(&mut world), bank(&world)), (c_before, b_before));
                world.click_button(0, &make_button(0x13, 50));
                assert_eq!((carried(&mut world), bank(&world)), (c_before, b_before));
            }
        }

        // A missing player room must not clear the interaction.
        {
            let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
            unit.room = None;
        }
        world.click_button(0, &make_button(0x12, 0));
        assert_eq!(world.act_slot(0).world.interact[0], Some(stash_guid));
        {
            let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
            unit.room = Some(stash_global_room);
            unit.pos = (stash_pos[0] + 2, stash_pos[1]);
        }
        assert_eq!(world.act_slot(0).world.interact[0], Some(stash_guid));
        world.click_button(0, &make_button(0x12, 0));
        assert_eq!(world.act_slot(0).world.interact[0], None);
    }
}
