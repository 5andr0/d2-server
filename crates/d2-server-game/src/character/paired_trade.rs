//! Handle player interactions, trade buttons (0x4F), cancellation, departure and player event 13
//! for both hosts.
//!
//! Paired owners trade gold only. With no item commands, only timer callbacks can enter states 7,
//! 8, 11 and 14 through 16. The live world assigns a seat per client index and uses
//! `crate::item::trade` for trade grids, validation and inventory backups.
//!
//! Pending inventory work includes flag bits 22 and 23 and updates for items still present. Trade
//! delays use a millisecond clock with a configurable origin.

use d2_gs::d2gs_events::GameEvent;

use super::{Peer, PeerReply, ServerMessage, s2c};

/// Start above five seconds so a new player's zero acceptance time is already outside the
/// cooldown. Later checks use elapsed time.
pub(super) const DEFAULT_TICK_ORIGIN: u32 = 0x0100_0000;
/// Bit 22 locks the trade during an item change.
const FLAG_LOCK: u32 = 0x40_0000;
/// Bit 23 marks pending cleanup or commit.
const FLAG_SETTLE: u32 = 0x80_0000;
/// Player interaction and trade distance limits.
const INTERACT_RANGE: i32 = 0x32;
const TRADE_RANGE: i32 = 8;
/// Town level IDs in act order.
const TOWNS: [u8; 5] = [1, 40, 75, 103, 109];
/// Player width for distance checks.
const PLAYER_SIZE: i32 = 2;

/// Trade states used by commands and player event 13.
pub(super) mod state {
    pub(in super::super) const NONE: u32 = 0;
    pub(in super::super) const INIT_SIDE_A: u32 = 1;
    pub(in super::super) const INIT_SIDE_B: u32 = 2;
    pub(in super::super) const ACTIVE: u32 = 3;
    pub(in super::super) const PLAYER_ACCEPTED: u32 = 4;
    pub(in super::super) const REFRESH_BEGIN: u32 = 5;
    pub(in super::super) const REFRESH_DONE: u32 = 6;
    pub(in super::super) const LOCK_BEGIN: u32 = 7;
    pub(in super::super) const LOCK_SETTLE: u32 = 8;
    pub(in super::super) const CANCEL_BEGIN: u32 = 9;
    pub(in super::super) const CANCEL_DONE: u32 = 10;
    pub(in super::super) const LOCK_WAIT: u32 = 11;
    pub(in super::super) const ABORT_BEGIN: u32 = 12;
    pub(in super::super) const ABORT_DONE: u32 = 13;
    pub(in super::super) const LOCK2_BEGIN: u32 = 14;
    pub(in super::super) const LOCK2_SETTLE: u32 = 15;
    pub(in super::super) const LOCK2_WAIT: u32 = 16;
}

/// One placed owner as the trade code reads it.
#[derive(Clone, Copy)]
pub(super) struct Trader<'a> {
    pub(super) peer: Peer,
    pub(super) unit_id: u32,
    pub(super) name: &'a [u8],
    /// Player level used to determine the carried gold limit.
    pub(super) level: u32,
    /// Restored gold before any trade changes.
    pub(super) saved_gold: u32,
    pub(super) position: [u16; 2],
    pub(super) area: u8,
    /// Another interaction, a cursor item or a pending cutscene blocks trade. Paired owners have
    /// none of these.
    pub(super) busy: bool,
}

/// Gold snapshot, offer and acceptance deadline for one trade participant.
#[derive(Clone, Copy, Default)]
struct TradeCopy {
    gold_offered: u32,
    /// Carried gold at the time of backup.
    gold: u32,
    accept_lock_end_tick: u32,
}

#[derive(Default)]
struct Seat {
    /// Retain the player's GUID until the unit is released.
    unit_id: u32,
    /// Current trade state for this seat.
    state: u32,
    /// GUID of the player this seat is interacting with.
    interact: Option<u32>,
    /// Pending inventory lock and settlement flags.
    flags: u32,
    copy: Option<TradeCopy>,
    /// Timestamp used to enforce the trade cooldown.
    accept_trade_tick: u32,
    /// Throttle busy and recent-trade messages.
    message_tick: u32,
    /// Live carried gold after the first trade change.
    gold: Option<u32>,
}

pub(super) struct PairedTrade {
    seats: Vec<Seat>,
    /// Player event 13 timers in insertion order: (frame, seat).
    timers: Vec<(u32, usize)>,
    tick_origin: u32,
    tick: u32,
    /// The host frame of the last `advance`: a departure's cleanup follows that frame.
    frame: u32,
    /// Inventory clears for remaining players and the partner's cancellation.
    departure: Vec<PeerReply>,
    /// The host refreshes Classic completion status before each handler.
    pub(super) classic_completed: bool,
}

/// The placed players by seat.
type Traders<'a> = [Option<Trader<'a>>];

/// The trade copy's item side by seat: the live world's carried items (`crate::item::trade`).
/// The paired owners carry no items ([`NoItems`]): empty trade grids, nothing to restore.
pub(super) trait TradeItems {
    /// Back up this seat's inventory in save format.
    fn backup(&mut self, _seat: usize) {}
    /// Request the player's room update even if the backup contains no items.
    fn refresh_inventory(&mut self, _seat: usize) {}
    /// Replace carried items from the backup. Insert direct item messages at reply count
    /// `at_reply`. The caller restores gold separately.
    fn restore(&mut self, _seat: usize, _at_reply: usize) {}
    /// Rebuild book and scroll skill counts and insert their messages at `at_reply`.
    fn rebuild_book_quantities(&mut self, _seat: usize, _at_reply: usize) {}
    /// Release the seat's item backup.
    fn free(&mut self, _seat: usize) {}
    /// Check whether both offers fit. The error indicates which side lacks space.
    fn can_be_traded(&mut self, _a: usize, _b: usize) -> Result<(), bool> {
        Ok(())
    }
    /// Check whether the receiver can pick up the offered items.
    fn offer_pickable(&mut self, _owner: usize, _receiver: usize) -> bool {
        true
    }
    /// Move the offer and insert direct item messages at `at_reply`. Return false when a clone
    /// does not fit so the caller can send the errors.
    fn move_offer(&mut self, _src: usize, _dst: usize, _at_reply: usize) -> bool {
        true
    }
    /// Clone an offer on the partner's grid 1. Return false if there is no room.
    fn add_clone(&mut self, _seat: usize, _partner: usize, _guid: u32) -> bool {
        false
    }
    /// Remove the partner's clone when the owner takes the item onto the cursor.
    fn take_clone(&mut self, _seat: usize, _partner: usize, _guid: u32) {}
    /// Check for pending updates that still refer to existing items.
    fn has_pending_updates(&self, _seat: usize) -> bool {
        false
    }
    /// Drop the excess at the payee's position when a credit exceeds the carried gold limit.
    fn drop_gold_overflow(&mut self, _seat: usize, _amount: u32) {}
}

/// No carried items (the paired owners).
pub(super) struct NoItems;

impl TradeItems for NoItems {}

/// Trade conditions checked before moving an item.
#[derive(Clone, Copy, Debug)]
pub(super) struct Gate {
    pub(super) partner: Option<usize>,
    pub(super) partner_copy: bool,
    /// Whether either participant has the settlement flag (0x800000).
    pub(super) settling: bool,
    pub(super) state: u32,
}

struct Out<'r, 't> {
    traders: &'r Traders<'t>,
    replies: &'r mut Vec<PeerReply>,
    items: &'r mut dyn TradeItems,
}

impl Out<'_, '_> {
    fn rebuild_books(&mut self, first: usize, second: usize) {
        let at_reply = self.replies.len();
        for seat in [first, second] {
            self.items.rebuild_book_quantities(seat, at_reply);
        }
    }

    fn send(&mut self, seat: usize, message: ServerMessage) {
        if let Some(trader) = &self.traders[seat] {
            self.replies.push(PeerReply {
                to: trader.peer.connection,
                message,
            });
        }
    }

    fn action(&mut self, seat: usize, action: u8) {
        self.send(
            seat,
            ServerMessage::TradeAction(s2c::TradeAction { action }),
        );
    }

    fn gold(&mut self, seat: usize, gold: u32, own_gold: u8) {
        self.send(
            seat,
            ServerMessage::TradeGold(s2c::TradeGold { own_gold, gold }),
        );
    }

    /// Send a 0x5A event with zero color and argument and an optional name.
    fn event(&mut self, seat: usize, event_type: u8, name: Option<&[u8]>) {
        let mut text = [0; 32];
        if let Some(name) = name {
            let len = name.len().min(15);
            text[..len].copy_from_slice(&name[..len]);
        }
        self.send(
            seat,
            ServerMessage::GameEvent(
                GameEvent::Text {
                    event_type,
                    color: 0,
                    param: 0,
                    param_byte: 0,
                    text,
                }
                .to_message(),
            ),
        );
    }
}

impl PairedTrade {
    pub(super) fn new(tick_origin: u32) -> Self {
        Self::with_seats(tick_origin, 2)
    }

    /// A trade state of `seats` seats (the live world's client indices).
    pub(super) fn with_seats(tick_origin: u32, seats: usize) -> Self {
        Self {
            seats: (0..seats).map(|_| Seat::default()).collect(),
            timers: Vec::new(),
            tick_origin,
            tick: tick_origin,
            frame: 0,
            departure: Vec::new(),
            classic_completed: false,
        }
    }

    /// Sample the millisecond clock for this frame's handlers and timers.
    pub(super) fn sample_clock(&mut self, elapsed_millis: u64) {
        self.tick = self.tick_origin.wrapping_add(elapsed_millis as u32);
    }

    /// Reset the acceptance timestamp when a new player takes this seat.
    pub(super) fn admit(&mut self, seat: usize, unit_id: u32) {
        if self.seats.len() <= seat {
            self.seats.resize_with(seat + 1, Seat::default);
        }
        self.seats[seat] = Seat {
            unit_id,
            ..Seat::default()
        };
        self.timers.retain(|&(_, timer_seat)| timer_seat != seat);
    }

    /// The gold a trade gave the seat's current unit, for its vitals and its save.
    pub(super) fn gold(&self, seat: usize) -> Option<u32> {
        self.seats[seat].gold
    }

    /// The gold a trade gave the seat's current unit since the last call; the live world
    /// writes it into the carried gold, which the next handler reads as `saved_gold`.
    pub(super) fn take_gold(&mut self, seat: usize) -> Option<u32> {
        self.seats.get_mut(seat)?.gold.take()
    }

    /// Return the GUID of this seat's player interaction.
    pub(super) fn interaction(&self, seat: usize) -> Option<u32> {
        self.seats.get(seat)?.interact
    }

    /// Mirror interactions cleared or replaced by other live-world handlers.
    pub(super) fn set_interaction(&mut self, seat: usize, guid: Option<u32>) {
        if let Some(seat) = self.seats.get_mut(seat) {
            seat.interact = guid;
        }
    }

    /// Snapshot the seat's trade conditions before an item command.
    pub(super) fn gate(&self, seat: usize, traders: &Traders<'_>) -> Gate {
        let Some(own) = self.seats.get(seat) else {
            return Gate { partner: None, partner_copy: false, settling: false, state: state::NONE };
        };
        let partner = own.interact.and_then(|guid| Self::find(traders, guid));
        let settling = |seat: &Seat| seat.flags & FLAG_SETTLE != 0;
        Gate {
            partner,
            partner_copy: partner.is_some_and(|other| self.seats[other].copy.is_some()),
            settling: settling(own) || partner.is_some_and(|other| settling(&self.seats[other])),
            state: own.state,
        }
    }

    /// Lock the initiating seat (0x400000), put both players in state 7 and schedule event 13 for
    /// the next frame. Send 0x77 06 to the initiator first.
    pub(super) fn initiate(&mut self, seat: usize, game_frame: u32, traders: &Traders<'_>, replies: &mut Vec<PeerReply>) {
        let Some(partner) = self.seats[seat].interact.and_then(|guid| Self::find(traders, guid)) else {
            return;
        };
        self.seats[seat].flags |= FLAG_LOCK;
        self.seats[seat].state = state::LOCK_BEGIN;
        self.seats[partner].state = state::LOCK_BEGIN;
        self.set_event(seat, game_frame.wrapping_add(1));
        self.set_event(partner, game_frame.wrapping_add(1));
        let mut out = Out { traders, replies, items: &mut NoItems };
        out.action(seat, 6);
        out.action(partner, 6);
    }

    /// If either side accepted, send four zero offers (0x79) and return both sides to active
    /// trade.
    fn withdraw_acceptance(&mut self, seat: usize, partner: usize, out: &mut Out<'_, '_>) {
        if self.seats[seat].state != state::PLAYER_ACCEPTED && self.seats[partner].state != state::PLAYER_ACCEPTED {
            return;
        }
        out.gold(seat, 0, 0);
        out.gold(seat, 0, 1);
        out.gold(partner, 0, 0);
        out.gold(partner, 0, 1);
        self.send_trade_complete(seat, partner, out);
    }

    /// Mirror a grid 2 placement on the partner's grid 1 and withdraw acceptances. Send 0x77 0c
    /// without a partner and cancel in state 9 if the clone does not fit.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_item(&mut self, seat: usize, guid: u32, game_frame: u32, traders: &Traders<'_>, replies: &mut Vec<PeerReply>, items: &mut dyn TradeItems) {
        let mut out = Out { traders, replies, items };
        let Some(partner) = self.seats[seat].interact.and_then(|guid| Self::find(traders, guid)) else {
            out.action(seat, 0x0c);
            return;
        };
        if !out.items.add_clone(seat, partner, guid) {
            self.cancel(seat, partner, state::CANCEL_BEGIN, game_frame, &mut out);
            return;
        }
        self.withdraw_acceptance(seat, partner, &mut out);
    }

    /// Taking an offer back removes its clone and locks both accept buttons for ten seconds. Send
    /// 0x77 0e to the owner first, then the partner, and withdraw acceptances. Without a partner
    /// send 0x77 0c.
    pub(super) fn transfer(&mut self, seat: usize, guid: u32, traders: &Traders<'_>, replies: &mut Vec<PeerReply>, items: &mut dyn TradeItems) {
        let mut out = Out { traders, replies, items };
        let Some(partner) = self.seats[seat].interact.and_then(|guid| Self::find(traders, guid)) else {
            out.action(seat, 0x0c);
            return;
        };
        out.items.take_clone(seat, partner, guid);
        let lock = self.tick.wrapping_add(10_000);
        for side in [seat, partner] {
            if let Some(copy) = &mut self.seats[side].copy {
                copy.accept_lock_end_tick = lock;
            }
        }
        out.action(seat, 0x0e);
        out.action(partner, 0x0e);
        self.withdraw_acceptance(seat, partner, &mut out);
    }

    pub(super) fn has_timers(&self) -> bool {
        !self.timers.is_empty()
    }

    pub(super) fn note_frame(&mut self, frame: u32) {
        self.frame = frame;
    }

    pub(super) fn take_departure_replies(&mut self) -> Vec<PeerReply> {
        std::mem::take(&mut self.departure)
    }

    fn current_gold(&self, seat: usize, traders: &Traders<'_>) -> u32 {
        self.seats[seat]
            .gold
            .or_else(|| traders[seat].map(|trader| trader.saved_gold))
            .unwrap_or(0)
    }

    fn gold_limit(traders: &Traders<'_>, seat: usize) -> u32 {
        traders[seat].map_or(0, |trader| trader.level.wrapping_mul(10_000))
    }

    /// Apply a signed gold change, resetting an out-of-range balance to zero.
    fn change_gold(&mut self, seat: usize, difference: i32, traders: &Traders<'_>) {
        let current = self.current_gold(seat, traders) as i32;
        let next = current.wrapping_add(difference);
        let limit = Self::gold_limit(traders, seat) as i32;
        let value = if next < 0 || next > limit {
            0
        } else {
            next as u32
        };
        self.seats[seat].gold = Some(value);
    }

    /// Credit up to the payee's carried gold limit and drop any excess via `drop_gold_overflow`.
    fn give_gold_or_drop(&mut self, seat: usize, amount: u32, out: &mut Out<'_, '_>) {
        let traders = out.traders;
        let limit = Self::gold_limit(traders, seat);
        let current = self.current_gold(seat, traders);
        if current == limit {
            out.items.drop_gold_overflow(seat, amount);
            return;
        }
        if current.wrapping_add(amount) > limit {
            self.change_gold(seat, limit.wrapping_sub(current) as i32, traders);
            out.items
                .drop_gold_overflow(seat, current.wrapping_sub(limit).wrapping_add(amount));
            return;
        }
        self.change_gold(seat, amount as i32, traders);
    }

    /// Check flags 0x400000 and 0x800000 and pending updates for items still present.
    fn pending(&self, seat: usize, items: &dyn TradeItems) -> bool {
        self.seats[seat].flags & (FLAG_LOCK | FLAG_SETTLE) != 0 || items.has_pending_updates(seat)
    }

    /// Find a placed owner by player GUID.
    fn find(traders: &Traders<'_>, guid: u32) -> Option<usize> {
        traders
            .iter()
            .position(|trader| trader.is_some_and(|trader| trader.unit_id == guid))
    }

    fn set_event(&mut self, seat: usize, frame: u32) {
        self.timers.push((frame, seat));
    }

    fn remove_events(&mut self, seat: usize) {
        self.timers.retain(|&(_, timer_seat)| timer_seat != seat);
    }

    /// Process player interaction at ingress, before `frame` starts. Paired owners cannot walk
    /// toward a distant trade target, so ignore out-of-range requests.
    pub(super) fn interact(
        &mut self,
        seat: usize,
        guid: u32,
        traders: &Traders<'_>,
        replies: &mut Vec<PeerReply>,
    ) {
        let (Some(me), Some(other)) = (traders[seat], Self::find(traders, guid)) else {
            return;
        };
        let Some(target) = traders[other] else {
            return;
        };
        if other == seat || me.area != target.area {
            return;
        }
        let distance = crate::monster::live::distance_between(
            (
                (i32::from(me.position[0]), i32::from(me.position[1])),
                PLAYER_SIZE,
            ),
            (
                (i32::from(target.position[0]), i32::from(target.position[1])),
                PLAYER_SIZE,
            ),
        );
        if distance > INTERACT_RANGE || distance > TRADE_RANGE {
            return;
        }
        let mut out = Out { traders, replies, items: &mut NoItems };
        self.check_can_start(seat, other, &mut out);
    }

    /// The live area has already checked interaction range and handled corpse targets.
    pub(super) fn start(&mut self, seat: usize, guid: u32, traders: &Traders<'_>, replies: &mut Vec<PeerReply>) {
        let Some(other) = Self::find(traders, guid) else {
            return;
        };
        if other == seat || traders[seat].is_none() {
            return;
        }
        let mut out = Out { traders, replies, items: &mut NoItems };
        self.check_can_start(seat, other, &mut out);
    }

    /// Check the interaction and busy state before starting trade. Paired owners have no cursor
    /// items or pending cutscenes.
    fn check_can_start(&mut self, me: usize, other: usize, out: &mut Out<'_, '_>) {
        let busy = |trade: &Self, seat: usize| {
            trade.seats[seat].interact.is_some() || out.traders[seat].is_some_and(|trader| trader.busy)
        };
        if busy(self, me) || self.classic_completed {
            return;
        }
        let tick = self.tick;
        let other_name = out.traders[other].map(|trader| trader.name);
        if busy(self, other) {
            if tick.wrapping_sub(self.seats[me].message_tick) > 1000 {
                out.event(me, 8, other_name);
                self.seats[me].message_tick = tick;
            }
        } else if tick.wrapping_sub(self.seats[other].accept_trade_tick) < 5000 {
            if self.seats[me].message_tick.wrapping_add(1000) < tick {
                self.seats[me].message_tick = tick;
                out.event(me, 9, other_name);
            }
        } else if self.seats[me].state == state::NONE && self.seats[other].state == state::NONE {
            if tick.wrapping_sub(self.seats[me].accept_trade_tick) < 5000 {
                if tick > self.seats[me].message_tick.wrapping_add(1000) {
                    out.event(me, 9, None);
                    self.seats[me].message_tick = tick;
                }
            } else if [me, other]
                .into_iter()
                .all(|seat| out.traders[seat].is_some_and(|trader| TOWNS.contains(&trader.area)))
            {
                self.seats[me].interact = out.traders[other].map(|trader| trader.unit_id);
                self.seats[other].interact = out.traders[me].map(|trader| trader.unit_id);
                out.action(me, 0);
                out.action(other, 1);
                self.seats[me].state = state::INIT_SIDE_A;
                self.seats[other].state = state::INIT_SIDE_B;
            } else {
                self.seats[me].interact = None;
                self.seats[other].interact = None;
            }
        }
    }

    /// Process trade buttons before `frame` starts. Stash and cube actions require object or item
    /// interactions that a player trade cannot supply.
    pub(super) fn click_button(
        &mut self,
        seat: usize,
        button: u16,
        gold: u32,
        frame: u32,
        traders: &Traders<'_>,
        replies: &mut Vec<PeerReply>,
    ) {
        self.click_button_with(seat, button, gold, frame, traders, replies, &mut NoItems);
    }

    /// [`Self::click_button`] with the carried items.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn click_button_with(
        &mut self,
        seat: usize,
        button: u16,
        gold: u32,
        frame: u32,
        traders: &Traders<'_>,
        replies: &mut Vec<PeerReply>,
        items: &mut dyn TradeItems,
    ) {
        let game_frame = frame.wrapping_sub(1);
        let mut out = Out { traders, replies, items };
        if traders[seat].is_none() {
            return;
        }
        let Some(guid) = self.seats[seat].interact else {
            out.action(seat, 0x0c);
            return;
        };
        if (0x12..=0x14).contains(&button) || (0x17..=0x18).contains(&button) {
            return;
        }
        let Some(partner) = Self::find(traders, guid) else {
            if !self.pending(seat, &*out.items) {
                out.action(seat, 0x0c);
            }
            return;
        };
        let initial = |state| matches!(state, state::INIT_SIDE_A | state::INIT_SIDE_B);
        match button {
            2 => {
                if !(initial(self.seats[seat].state) && initial(self.seats[partner].state))
                    && (self.pending(seat, &*out.items) || self.pending(partner, &*out.items))
                {
                    return;
                }
                self.cancel(seat, partner, state::CANCEL_BEGIN, game_frame, &mut out);
                self.seats[partner].accept_trade_tick = self.tick;
                self.seats[seat].accept_trade_tick = self.tick;
            }
            3 => {
                if self.pending(seat, &*out.items) || self.pending(partner, &*out.items) {
                    match self.seats[seat].state {
                        state::LOCK_BEGIN => self.seats[seat].state = state::LOCK2_BEGIN,
                        state::LOCK_SETTLE => self.seats[seat].state = state::LOCK2_SETTLE,
                        _ => self.cancel(seat, partner, state::ABORT_BEGIN, game_frame, &mut out),
                    }
                    return;
                }
                if self.classic_completed {
                    self.cancel(seat, partner, state::CANCEL_BEGIN, game_frame, &mut out);
                    return;
                }
                if self.seats[seat].state != state::INIT_SIDE_B
                    || self.seats[partner].state != state::INIT_SIDE_A
                {
                    self.cancel(seat, partner, state::ABORT_BEGIN, game_frame, &mut out);
                    return;
                }
                self.send_trade_complete(seat, partner, &mut out);
                if !self.init_copy(seat, &mut out) {
                    out.action(seat, 0x0c);
                    out.action(partner, 0x0c);
                    return;
                }
                if !self.init_copy(partner, &mut out) {
                    self.free_copy(seat, &mut out);
                    out.action(seat, 0x0c);
                    out.action(partner, 0x0c);
                    return;
                }
                for (recipient, subject) in [(seat, partner), (partner, seat)] {
                    let Some(subject) = traders[subject] else {
                        continue;
                    };
                    let mut name = vec![0; 16];
                    let len = subject.name.len().min(15);
                    name[..len].copy_from_slice(&subject.name[..len]);
                    out.send(
                        recipient,
                        ServerMessage::TradeAccepted(s2c::TradeAccepted {
                            name,
                            player_id: subject.unit_id,
                        }),
                    );
                }
            }
            8 => {
                if gold > self.current_gold(seat, traders) {
                    if !self.pending(seat, &*out.items) && !self.pending(partner, &*out.items) {
                        self.cancel(seat, partner, state::CANCEL_BEGIN, game_frame, &mut out);
                    }
                } else {
                    let limit = Self::gold_limit(traders, partner);
                    let partner_gold = self.current_gold(partner, traders);
                    let gold = if partner_gold.wrapping_add(gold) > limit {
                        limit.wrapping_sub(partner_gold)
                    } else {
                        gold
                    };
                    if let Some(copy) = &mut self.seats[seat].copy {
                        copy.gold_offered = gold;
                        out.gold(partner, gold, 0);
                        out.gold(seat, gold, 1);
                    }
                }
            }
            4 => {
                if self.pending(seat, &*out.items) || self.pending(partner, &*out.items) {
                    out.action(seat, 6);
                    return;
                }
                if self.seats[seat].state != state::ACTIVE {
                    out.action(seat, 6);
                    return;
                }
                out.action(partner, 5);
                self.seats[seat].state = state::PLAYER_ACCEPTED;
                if self.seats[partner].state != state::PLAYER_ACCEPTED {
                    return;
                }
                self.execute(partner, seat, game_frame, &mut out);
                self.seats[partner].accept_trade_tick = self.tick;
                self.seats[seat].accept_trade_tick = self.tick;
            }
            7 => {
                for side in [seat, partner] {
                    if self.seats[side].state == state::PLAYER_ACCEPTED {
                        self.seats[side].state = state::ACTIVE;
                    }
                }
                out.action(seat, 6);
                out.action(partner, 6);
            }
            _ => {}
        }
    }

    /// Send action 6 to `this` first, then return both sides to active trade.
    fn send_trade_complete(&mut self, this: usize, other: usize, out: &mut Out<'_, '_>) {
        out.action(this, 6);
        out.action(other, 6);
        self.seats[this].state = state::ACTIVE;
        self.seats[other].state = state::ACTIVE;
    }

    /// Back up inventory and gold once. Return false if this seat already has a copy.
    fn init_copy(&mut self, seat: usize, out: &mut Out<'_, '_>) -> bool {
        if self.seats[seat].copy.is_some() {
            return false;
        }
        out.items.backup(seat);
        let gold = self.current_gold(seat, out.traders);
        self.seats[seat].copy = Some(TradeCopy {
            gold,
            ..TradeCopy::default()
        });
        true
    }

    /// Release the gold and inventory backup together.
    fn free_copy(&mut self, seat: usize, out: &mut Out<'_, '_>) {
        if self.seats[seat].copy.take().is_some() {
            out.items.free(seat);
        }
    }

    /// Send 0x92 to the owner and then every other player before restoring inventory.
    fn remove_trade_display(&mut self, seat: usize, out: &mut Out<'_, '_>) {
        self.remove_trade_display_except(seat, None, out);
    }

    /// Omit a departing connection before recording the position of item replies.
    fn remove_trade_display_except(&mut self, seat: usize, departing: Option<usize>, out: &mut Out<'_, '_>) {
        let Some(copy) = self.seats[seat].copy else {
            return;
        };
        let removal = ServerMessage::TradeUnit(s2c::TradeUnit {
            unit_type: 0,
            unit_id: self.seats[seat].unit_id,
        });
        if Some(seat) != departing {
            out.send(seat, removal.clone());
        }
        for other in 0..out.traders.len() {
            if other != seat && Some(other) != departing {
                out.send(other, removal.clone());
            }
        }
        let at_reply = out.replies.len();
        out.items.restore(seat, at_reply);
        let traders = out.traders;
        let gold = self.current_gold(seat, traders);
        if gold as i32 > 0 {
            self.change_gold(seat, (gold as i32).wrapping_neg(), traders);
            self.change_gold(seat, copy.gold as i32, traders);
        }
    }

    /// Restore both players, close the trade and replace their timers with next-frame cleanup.
    fn cancel(
        &mut self,
        unit: usize,
        unit2: usize,
        unit_state: u32,
        game_frame: u32,
        out: &mut Out<'_, '_>,
    ) {
        for seat in [unit, unit2] {
            out.items.refresh_inventory(seat);
            self.seats[seat].flags |= FLAG_SETTLE;
        }
        self.seats[unit].interact = None;
        self.seats[unit2].interact = None;
        self.remove_trade_display(unit, out);
        self.remove_trade_display(unit2, out);
        self.free_copy(unit, out);
        self.free_copy(unit2, out);
        self.seats[unit].state = unit_state;
        self.seats[unit2].state = state::CANCEL_BEGIN;
        out.rebuild_books(unit, unit2);
        out.action(unit, 0x0c);
        out.action(unit2, 0x0c);
        self.remove_events(unit);
        self.remove_events(unit2);
        self.set_event(unit, game_frame.wrapping_add(1));
        self.set_event(unit2, game_frame.wrapping_add(1));
    }

    /// Clear both offers and schedule a refresh for the next frame, processing `unit2` first.
    fn reset(&mut self, unit2: usize, unit: usize, game_frame: u32, out: &mut Out<'_, '_>) {
        // A failed exchange keeps the window open. Report the current charges
        // before clearing the offers and the restored charges after the refresh.
        out.rebuild_books(unit2, unit);
        for seat in [unit2, unit] {
            out.items.refresh_inventory(seat);
            self.seats[seat].flags |= FLAG_SETTLE;
            if let Some(copy) = &mut self.seats[seat].copy {
                copy.gold_offered = 0;
            }
        }
        self.remove_trade_display(unit2, out);
        self.remove_trade_display(unit, out);
        for seat in [unit2, unit] {
            out.gold(seat, 0, 0);
            out.gold(seat, 0, 1);
        }
        out.action(unit2, 6);
        out.action(unit, 6);
        self.seats[unit2].state = state::REFRESH_BEGIN;
        self.seats[unit].state = state::REFRESH_BEGIN;
        out.rebuild_books(unit2, unit);
        self.set_event(unit2, game_frame.wrapping_add(1));
        self.set_event(unit, game_frame.wrapping_add(1));
    }

    /// Execute button 4 with the partner as `unit` and the clicking player as `unit2`.
    fn execute(&mut self, unit: usize, unit2: usize, game_frame: u32, out: &mut Out<'_, '_>) {
        let traders = out.traders;
        let offered =
            |seat: usize, trade: &Self| trade.seats[seat].copy.map_or(0, |copy| copy.gold_offered);
        // Check the clicking player's offer first. If the recipient exceeds the limit, send 0x77
        // 0a to the payer and 0x77 09 to the recipient, always addressing `unit2` first.
        for (payer, payee, errors) in [(unit2, unit, [10, 9]), (unit, unit2, [9, 10])] {
            let amount = offered(payer, self);
            if amount == 0 {
                continue;
            }
            if (self.current_gold(payer, traders) as i32) < amount as i32 {
                self.reset(unit2, unit, game_frame, out);
                return;
            }
            let limit = Self::gold_limit(traders, payee);
            if self.current_gold(payee, traders).wrapping_add(amount) > limit {
                self.reset(unit2, unit, game_frame, out);
                out.action(unit2, errors[0]);
                out.action(unit, errors[1]);
                return;
            }
        }
        // If either offer does not fit, clear both. Send 0x77 09 to the side short of space and
        // 0x77 0a to the other.
        if let Err(fit) = out.items.can_be_traded(unit2, unit) {
            for seat in [unit2, unit] {
                if let Some(copy) = &mut self.seats[seat].copy {
                    copy.gold_offered = 0;
                }
            }
            let (to_unit2, to_unit) = if fit { (9, 10) } else { (10, 9) };
            out.action(unit2, to_unit2);
            out.action(unit, to_unit);
            self.reset(unit2, unit, game_frame, out);
            return;
        }
        if !(out.items.offer_pickable(unit2, unit) && out.items.offer_pickable(unit, unit2)) {
            self.reset(unit2, unit, game_frame, out);
            return;
        }
        for seat in [unit2, unit] {
            self.seats[seat].flags |= FLAG_SETTLE;
            self.seats[seat].state = state::CANCEL_BEGIN;
        }
        self.set_event(unit2, game_frame.wrapping_add(1));
        self.set_event(unit, game_frame.wrapping_add(1));
        // A clone that does not fit sends 0x77 0a to the source and 0x77 09 to the receiver.
        for (src, dst) in [(unit2, unit), (unit, unit2)] {
            let at_reply = out.replies.len();
            if !out.items.move_offer(src, dst, at_reply) {
                out.action(src, 10);
                out.action(dst, 9);
                self.reset(unit2, unit, game_frame, out);
                return;
            }
        }
        for (payer, payee) in [(unit2, unit), (unit, unit2)] {
            let amount = offered(payer, self);
            if amount == 0 {
                continue;
            }
            if self.current_gold(payer, traders) as i32 >= amount as i32 {
                self.change_gold(payer, (amount as i32).wrapping_neg(), traders);
            }
            self.give_gold_or_drop(payee, amount, out);
        }
        self.seats[unit2].interact = None;
        self.seats[unit].interact = None;
        self.free_copy(unit2, out);
        self.free_copy(unit, out);
        out.rebuild_books(unit2, unit);
        out.action(unit2, 0x0d);
        out.action(unit, 0x0d);
    }

    /// Abort after party removal. The departing client is released during cleanup.
    pub(super) fn depart(&mut self, seat: usize, traders: &Traders<'_>) {
        self.depart_with(seat, traders, &mut NoItems);
    }

    /// [`Self::depart`] with the carried items.
    pub(super) fn depart_with(&mut self, seat: usize, traders: &Traders<'_>, items: &mut dyn TradeItems) {
        self.abort(seat, self.frame, traders, items);
        // Departure already saved the player. The next admission reloads the seat.
        let unit_id = self.seats[seat].unit_id;
        self.admit(seat, unit_id);
    }

    fn abort(&mut self, seat: usize, frame: u32, traders: &Traders<'_>, items: &mut dyn TradeItems) {
        let game_frame = frame;
        let mut replies = Vec::new();
        {
            let Some(guid) = self.seats[seat].interact else {
                return;
            };
            let Some(partner) = Self::find(traders, guid) else {
                return;
            };
            self.seats[seat].interact = None;
            if self.seats[partner].interact != Some(self.seats[seat].unit_id) {
                return;
            }
            let mut out = Out {
                traders,
                replies: &mut replies,
                items,
            };
            self.seats[seat].state = state::CANCEL_BEGIN;
            self.remove_trade_display_except(seat, Some(seat), &mut out);
            self.remove_trade_display_except(partner, Some(seat), &mut out);
            self.free_copy(seat, &mut out);
            self.free_copy(partner, &mut out);
            out.action(partner, 0x0c);
            self.seats[partner].interact = None;
            self.seats[partner].state = state::CANCEL_BEGIN;
            self.set_event(partner, game_frame.wrapping_add(1));
            self.departure.extend(replies);
        }
    }

    /// Dispatch player event 13 timers due at `frame`.
    pub(super) fn advance(
        &mut self,
        frame: u32,
        traders: &Traders<'_>,
        replies: &mut Vec<PeerReply>,
    ) {
        self.advance_with(frame, traders, replies, &mut NoItems);
    }

    /// [`Self::advance`] with the carried items.
    pub(super) fn advance_with(
        &mut self,
        frame: u32,
        traders: &Traders<'_>,
        replies: &mut Vec<PeerReply>,
        items: &mut dyn TradeItems,
    ) {
        self.frame = frame;
        while let Some(index) = self.timers.iter().position(|&(due, _)| due <= frame) {
            let (_, seat) = self.timers.remove(index);
            let mut out = Out {
                traders,
                replies: &mut *replies,
                items: &mut *items,
            };
            self.tick_state(seat, frame, &mut out);
        }
    }

    /// Advance one seat's trade state on player event 13.
    fn tick_state(&mut self, seat: usize, frame: u32, out: &mut Out<'_, '_>) {
        let current = self.seats[seat].state;
        if current <= state::PLAYER_ACCEPTED {
            return;
        }
        match current {
            state::LOCK_BEGIN => {
                self.seats[seat].state = state::LOCK_SETTLE;
                self.set_event(seat, frame.wrapping_add(1));
                return;
            }
            state::LOCK2_BEGIN => {
                self.seats[seat].state = state::LOCK2_SETTLE;
                self.set_event(seat, frame.wrapping_add(1));
                return;
            }
            state::LOCK_SETTLE => {
                self.seats[seat].flags &= !FLAG_LOCK;
                if self.seats[seat]
                    .copy
                    .is_some_and(|copy| copy.accept_lock_end_tick != 0)
                {
                    self.seats[seat].state = state::LOCK_WAIT;
                    self.set_event(seat, frame.wrapping_add(0x7d));
                } else {
                    self.seats[seat].state = state::ACTIVE;
                }
                return;
            }
            state::LOCK2_SETTLE => {
                self.seats[seat].flags &= !FLAG_LOCK;
                self.seats[seat].state = state::LOCK2_WAIT;
                self.set_event(seat, frame.wrapping_add(5));
                return;
            }
            state::LOCK2_WAIT => {
                if let Some(partner) = self.seats[seat]
                    .interact
                    .and_then(|guid| Self::find(out.traders, guid))
                {
                    let initial = |state| matches!(state, state::INIT_SIDE_A | state::INIT_SIDE_B);
                    if (initial(self.seats[seat].state) && initial(self.seats[partner].state))
                        || (!self.pending(seat, &*out.items) && !self.pending(partner, &*out.items))
                    {
                        self.cancel(seat, partner, state::ABORT_BEGIN, frame, out);
                        self.seats[partner].accept_trade_tick = self.tick;
                        self.seats[seat].accept_trade_tick = self.tick;
                        return;
                    }
                }
                self.set_event(seat, frame.wrapping_add(5));
                return;
            }
            _ => {}
        }
        match current {
            state::LOCK_WAIT => {
                let deadline = self.seats[seat]
                    .copy
                    .map_or(0, |copy| copy.accept_lock_end_tick);
                if deadline >= self.tick {
                    self.set_event(seat, frame.wrapping_add(0x19));
                    return;
                }
                self.seats[seat].state = state::ACTIVE;
                self.seats[seat].flags &= !(FLAG_LOCK | FLAG_SETTLE);
                if let Some(copy) = &mut self.seats[seat].copy {
                    copy.accept_lock_end_tick = 0;
                }
                out.action(seat, 0x0f);
            }
            state::CANCEL_BEGIN => {
                self.seats[seat].state = state::CANCEL_DONE;
                self.set_event(seat, frame.wrapping_add(1));
            }
            state::REFRESH_BEGIN => {
                self.seats[seat].state = state::REFRESH_DONE;
                self.set_event(seat, frame.wrapping_add(1));
            }
            state::REFRESH_DONE => {
                self.seats[seat].state = state::ACTIVE;
                self.seats[seat].flags &= !(FLAG_LOCK | FLAG_SETTLE);
            }
            state::ABORT_BEGIN => {
                self.seats[seat].state = state::ABORT_DONE;
                self.set_event(seat, frame.wrapping_add(4));
            }
            state::CANCEL_DONE | state::ABORT_DONE => {
                self.seats[seat].state = state::NONE;
                self.seats[seat].flags &= !(FLAG_LOCK | FLAG_SETTLE);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    fn trader(seat: u64, unit_id: u32, gold: u32) -> Trader<'static> {
        Trader {
            peer: Peer {
                identity: PeerIdentity(seat as u16 + 1),
                connection: ConnectionId(seat + 10),
            },
            unit_id,
            name: if seat == 0 { b"First" } else { b"Second" },
            level: 10,
            saved_gold: gold,
            position: [100, 100 + seat as u16 * 3],
            area: 1,
            busy: false,
        }
    }

    fn actions(replies: &[PeerReply], to: u64) -> Vec<u8> {
        replies
            .iter()
            .filter(|reply| reply.to == ConnectionId(to))
            .filter_map(|reply| match &reply.message {
                ServerMessage::TradeAction(action) => Some(action.action),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn trade_departure_clears_both_displays_for_every_remaining_player() {
        #[derive(Default)]
        struct Reloads(Vec<(usize, usize)>);
        impl TradeItems for Reloads {
            fn restore(&mut self, seat: usize, at_reply: usize) {
                self.0.push((seat, at_reply));
            }
        }
        let traders = [
            Some(trader(0, 1, 0)),
            Some(trader(1, 2, 0)),
            None,
            Some(Trader { area: 40, ..trader(3, 4, 0) }),
        ];
        let mut trade = PairedTrade::with_seats(10_000, traders.len());
        for (seat, player) in traders.iter().enumerate() {
            if let Some(player) = player {
                trade.admit(seat, player.unit_id);
            }
        }
        let mut setup = Vec::new();
        trade.start(0, 2, &traders, &mut setup);
        trade.click_button(1, 3, 0, 1, &traders, &mut setup);
        let mut reloads = Reloads::default();
        trade.depart_with(1, &traders, &mut reloads);
        let replies = trade.take_departure_replies();
        let clears = |to| replies.iter().filter(|reply| reply.to == ConnectionId(to)).filter_map(|reply| {
            match &reply.message {
                ServerMessage::TradeUnit(unit) if unit.unit_type == 0 => Some(unit.unit_id),
                _ => None,
            }
        }).collect::<Vec<_>>();
        assert_eq!(clears(10), [2, 1]);
        assert_eq!(clears(13), [2, 1]);
        assert_eq!(reloads.0, [(1, 2), (0, 4)]);
        assert_eq!(actions(&replies, 10), [0x0c]);
        assert_eq!(replies.len(), 5);
        assert_eq!(replies.last().unwrap().to, ConnectionId(10));
    }

    #[test]
    fn busy_target_notice_requires_more_than_a_second_even_across_tick_wrap() {
        let traders = [Some(trader(0, 1, 0)), Some(Trader { busy: true, ..trader(1, 2, 0) })];
        let mut trade = PairedTrade::new(u32::MAX - 500);
        trade.admit(0, 1);
        trade.admit(1, 2);

        // A busy target takes precedence over the recent-acceptance notice.
        trade.seats[1].accept_trade_tick = trade.tick;
        for (elapsed, notify) in [(0, true), (1000, false), (1001, true)] {
            trade.sample_clock(elapsed);
            let mut replies = Vec::new();
            trade.start(0, 2, &traders, &mut replies);
            assert_eq!(replies.len(), usize::from(notify));
            if notify {
                assert_eq!(replies[0].to, ConnectionId(10));
                let ServerMessage::GameEvent(message) = &replies[0].message else { panic!("expected busy notice") };
                assert_eq!(GameEvent::parse(message).event_type(), 8);
            }
            assert!(trade.seats.iter().all(|seat| seat.interact.is_none() && seat.state == state::NONE));
        }
    }

    #[test]
    fn lock_wait_polls_the_raw_deadline_and_expiry_sends_0f_to_the_ticking_owner() {
        // State 7 advances to 8 after one frame. With a deadline, poll after 125 frames and retry
        // every 25 while the deadline is current or future. Expiry restores active trade, clears
        // both flags and the deadline and sends 77 0f to this owner alone.
        let traders = [Some(trader(0, 1, 0)), Some(trader(1, 2, 0))];
        let mut trade = PairedTrade::new(0);
        trade.admit(0, 1);
        trade.admit(1, 2);
        trade.seats[0].state = state::LOCK_BEGIN;
        trade.seats[0].flags = FLAG_LOCK;
        trade.seats[0].copy = Some(TradeCopy {
            accept_lock_end_tick: 10_000,
            ..TradeCopy::default()
        });
        trade.set_event(0, 1);
        let mut replies = Vec::new();
        trade.advance(1, &traders, &mut replies);
        assert_eq!(trade.seats[0].state, state::LOCK_SETTLE);
        trade.advance(2, &traders, &mut replies);
        assert_eq!(trade.seats[0].state, state::LOCK_WAIT);
        assert_eq!(trade.seats[0].flags, 0);
        assert_eq!(trade.timers, [(2 + 0x7d, 0)]);
        trade.sample_clock(10_000);
        trade.advance(2 + 0x7d, &traders, &mut replies);
        assert_eq!(trade.timers, [(2 + 0x7d + 0x19, 0)]);
        assert!(replies.is_empty());
        trade.seats[0].flags = FLAG_LOCK | FLAG_SETTLE;
        trade.sample_clock(10_001);
        trade.advance(2 + 0x7d + 0x19, &traders, &mut replies);
        assert_eq!(trade.seats[0].state, state::ACTIVE);
        assert_eq!(trade.seats[0].flags, 0);
        assert_eq!(trade.seats[0].copy.unwrap().accept_lock_end_tick, 0);
        assert_eq!(actions(&replies, 10), [0x0f]);
        assert!(actions(&replies, 11).is_empty());
    }

    #[test]
    fn second_lock_waits_for_the_partner_then_cleans_up_both() {
        // 14 -> 15 after one frame, 15 -> 16 after five; 16 retries every five frames while
        // the partner is missing or an inventory is pending, then cancels with state 12.
        let traders = [Some(trader(0, 1, 0)), Some(trader(1, 2, 0))];
        let mut trade = PairedTrade::new(0);
        trade.admit(0, 1);
        trade.admit(1, 2);
        trade.seats[0].state = state::LOCK2_BEGIN;
        trade.seats[0].interact = Some(2);
        trade.seats[1].interact = Some(1);
        trade.seats[1].state = state::ACTIVE;
        trade.seats[1].flags = FLAG_SETTLE;
        trade.set_event(0, 1);
        let mut replies = Vec::new();
        for frame in [1, 2, 7, 12] {
            trade.advance(frame, &traders, &mut replies);
        }
        assert_eq!(trade.seats[0].state, state::LOCK2_WAIT);
        assert_eq!(trade.timers, [(17, 0)]);
        trade.seats[1].flags = 0;
        trade.advance(17, &traders, &mut replies);
        assert_eq!(trade.seats[0].state, state::ABORT_BEGIN);
        assert_eq!(trade.seats[1].state, state::CANCEL_BEGIN);
        assert_eq!(actions(&replies, 10), [0x0c]);
        assert_eq!(actions(&replies, 11), [0x0c]);
        assert_eq!(trade.timers, [(18, 0), (18, 1)]);
        for frame in 18..=22 {
            trade.advance(frame, &traders, &mut replies);
        }
        assert_eq!(trade.seats[0].state, state::NONE);
        assert_eq!(trade.seats[1].state, state::NONE);
        assert!(trade.timers.is_empty());
    }

    #[test]
    fn a_short_offer_resets_and_overflow_reports_both_errors() {
        // Insufficient funds reset both offers (0x79 zeros, 77 06 to each, state 5). A recipient
        // over the gold limit also sends 77 0a to the payer and 77 09 to the recipient after
        // reset.
        let mut traders = [Some(trader(0, 1, 500)), Some(trader(1, 2, 0))];
        let copy = |gold_offered, gold| {
            Some(TradeCopy {
                gold_offered,
                gold,
                accept_lock_end_tick: 0,
            })
        };
        let mut trade = PairedTrade::new(0);
        for seat in 0..2 {
            trade.admit(seat, seat as u32 + 1);
            trade.seats[seat].state = state::PLAYER_ACCEPTED;
        }
        trade.seats[0].copy = copy(600, 500);
        trade.seats[1].copy = copy(0, 0);
        let mut replies = Vec::new();
        let mut out = Out {
            traders: &traders,
            replies: &mut replies,
            items: &mut NoItems,
        };
        trade.execute(1, 0, 0, &mut out);
        assert_eq!(actions(&replies, 10), [6]);
        assert_eq!(actions(&replies, 11), [6]);
        assert_eq!(trade.seats[0].state, state::REFRESH_BEGIN);

        traders[1].as_mut().unwrap().saved_gold = 99_800;
        let mut trade = PairedTrade::new(0);
        for seat in 0..2 {
            trade.admit(seat, seat as u32 + 1);
            trade.seats[seat].state = state::PLAYER_ACCEPTED;
        }
        trade.seats[0].copy = copy(300, 500);
        trade.seats[1].copy = copy(0, 99_800);
        let mut replies = Vec::new();
        let mut out = Out {
            traders: &traders,
            replies: &mut replies,
            items: &mut NoItems,
        };
        trade.execute(1, 0, 0, &mut out);
        assert_eq!(actions(&replies, 10), [6, 10]);
        assert_eq!(actions(&replies, 11), [6, 9]);
        assert_eq!(trade.gold(0), Some(500));
    }

    #[test]
    fn trade_rollback_rebuilds_charges_in_order_for_cancel_and_failed_exchange() {
        #[derive(Default)]
        struct FullBackpack {
            calls: Vec<(&'static str, usize, usize)>,
            refreshes: Vec<usize>,
        }
        impl TradeItems for FullBackpack {
            fn can_be_traded(&mut self, _a: usize, _b: usize) -> Result<(), bool> {
                Err(false)
            }
            fn refresh_inventory(&mut self, seat: usize) {
                self.refreshes.push(seat);
            }
            fn restore(&mut self, seat: usize, at_reply: usize) {
                self.calls.push(("restore", seat, at_reply));
            }
            fn rebuild_book_quantities(&mut self, seat: usize, at_reply: usize) {
                self.calls.push(("rebuild", seat, at_reply));
            }
        }

        let traders = [Some(trader(0, 1, 0)), Some(trader(1, 2, 0))];
        for button in [2, 4] {
            let mut trade = PairedTrade::new(10_000);
            trade.admit(0, 1);
            trade.admit(1, 2);
            let mut replies = Vec::new();
            trade.start(0, 2, &traders, &mut replies);
            trade.click_button(1, 3, 0, 1, &traders, &mut replies);
            if button == 4 {
                trade.click_button(0, 4, 0, 1, &traders, &mut replies);
            }
            replies.clear();
            let mut items = FullBackpack::default();
            trade.click_button_with(1, button, 0, 1, &traders, &mut replies, &mut items);
            assert_eq!(items.refreshes, [1, 0]);
            if button == 2 {
                // Two clears per owner, then both rebuilds before either close.
                assert_eq!(actions(&replies, 10), [0x0c]);
                assert_eq!(actions(&replies, 11), [0x0c]);
                assert_eq!(items.calls, [
                    ("restore", 1, 2), ("restore", 0, 4),
                    ("rebuild", 1, 4), ("rebuild", 0, 4),
                ]);
            } else {
                // Acceptance and two errors precede rollback. Four gold resets
                // and two refreshes follow the clears before the final rebuild.
                assert_eq!(actions(&replies, 10), [5, 9, 6]);
                assert_eq!(actions(&replies, 11), [10, 6]);
                assert_eq!(items.calls, [
                    ("rebuild", 1, 3), ("rebuild", 0, 3),
                    ("restore", 1, 5), ("restore", 0, 7),
                    ("rebuild", 1, 13), ("rebuild", 0, 13),
                ]);
            }
        }
    }

    /// Free both trade backups and rebuild book and scroll quantities for the clicking player and
    /// then the partner before sending 0x77 0d to each.
    #[test]
    fn a_completed_trade_rebuilds_both_book_quantities_before_the_done_actions() {
        #[derive(Default)]
        struct Calls(Vec<(&'static str, usize, usize)>);
        impl TradeItems for Calls {
            fn free(&mut self, seat: usize) {
                self.0.push(("free", seat, 0));
            }
            fn rebuild_book_quantities(&mut self, seat: usize, at_reply: usize) {
                self.0.push(("rebuild", seat, at_reply));
            }
        }
        let traders = [Some(trader(0, 1, 500)), Some(trader(1, 2, 500))];
        let mut trade = PairedTrade::new(0);
        for seat in 0..2 {
            trade.admit(seat, seat as u32 + 1);
            trade.seats[seat].state = state::PLAYER_ACCEPTED;
            trade.seats[seat].copy = Some(TradeCopy { gold_offered: 0, gold: 500, accept_lock_end_tick: 0 });
        }
        let mut replies = Vec::new();
        let mut calls = Calls::default();
        let mut out = Out { traders: &traders, replies: &mut replies, items: &mut calls };
        trade.execute(1, 0, 0, &mut out);
        let before = replies.len() - 2;
        assert_eq!(actions(&replies, 10), [0x0d]);
        assert_eq!(actions(&replies, 11), [0x0d]);
        assert_eq!(calls.0, vec![("free", 0, 0), ("free", 1, 0), ("rebuild", 0, before), ("rebuild", 1, before)]);
    }

    #[test]
    fn give_gold_or_drop_forwards_overflow_to_trade_items() {
        #[derive(Default)]
        struct Capture(Vec<(usize, u32)>);
        impl TradeItems for Capture {
            fn drop_gold_overflow(&mut self, seat: usize, amount: u32) {
                self.0.push((seat, amount));
            }
        }
        // trader(seat, unit_id, saved_gold) has level 10 -> limit 100_000.
        let traders = [Some(trader(0, 1, 99_600)), Some(trader(1, 2, 100_000))];
        let mut trade = PairedTrade::new(0);
        let mut replies = Vec::new();
        let mut capture = Capture::default();
        let mut out = Out {
            traders: &traders,
            replies: &mut replies,
            items: &mut capture,
        };
        // Crossing the limit: seat 0 caps at 100_000 and drops 350.
        trade.give_gold_or_drop(0, 750, &mut out);
        // Already at limit: seat 1 stays at 100_000 and drops full 500.
        trade.give_gold_or_drop(1, 500, &mut out);
        assert_eq!(trade.gold(0), Some(100_000));
        assert_eq!(trade.gold(1), None);
        assert_eq!(capture.0, vec![(0, 350), (1, 500)]);
    }
}
