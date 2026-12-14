use std::collections::VecDeque;

use d2_gs::d2gs_events::GameEvent;

use super::{Peer, PeerReply, ServerMessage, peer_visibility::PeerSnapshot, s2c};

#[derive(Clone, Copy)]
struct Member {
    seat: usize,
    peer: Peer,
}

#[derive(Clone, Copy)]
enum Notice {
    Join(Member),
    Assign(Member),
    State(Member),
    Flags(Member, Member),
    JoinAnnouncement { subject: Member, text: [u8; 32] },
}

impl Notice {
    fn mentions(self, peer: Peer) -> bool {
        match self {
            Self::Join(subject) | Self::Assign(subject) | Self::State(subject) => {
                subject.peer == peer
            }
            Self::Flags(from, to) => from.peer == peer || to.peer == peer,
            Self::JoinAnnouncement { subject, .. } => subject.peer == peer,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Departure {
    Present,
    Left,
    Disbanded,
}

#[derive(Clone, Copy)]
enum DepartureEvent {
    /// The server disconnected the client: the event of this message type with the name and
    /// the account, ahead of the 0x5C.
    Disconnected(u8, [u8; 32]),
    /// A connection that ended without a leave request: the type 0 event with the name and
    /// an empty account, before the cleanup.
    Dropped([u8; 32]),
    Graceful([u8; 32]),
}

impl DepartureEvent {
    fn message(self) -> ServerMessage {
        let (event_type, text) = match self {
            Self::Disconnected(event_type, text) => (event_type, text),
            Self::Dropped(text) => (0, text),
            Self::Graceful(text) => (3, text),
        };
        ServerMessage::GameEvent(
            GameEvent::Text {
                event_type,
                color: 4,
                param: 0,
                param_byte: 0,
                text,
            }
            .to_message(),
        )
    }
}

#[derive(Clone, Copy)]
struct Published {
    subject: Peer,
    unit_id: u32,
    departure: Departure,
    departure_event: Option<DepartureEvent>,
    neutral_state_queued: bool,
}

struct Recipient {
    peer: Peer,
    published: [Option<Published>; 2],
    // At most two roster rows, five neutral seeds and two join announcements.
    // Unlink drops every pending mention of that generation before the seat can be reused.
    pending: VecDeque<Notice>,
}

impl Recipient {
    fn next_message(
        &mut self,
        notice: Notice,
        ready: &[Option<PeerSnapshot<'_>>; 2],
        levels: &[Option<u16>; 2],
    ) -> Option<ServerMessage> {
        let advertised = |member: Member| {
            let row = self.published[member.seat]?;
            (ready[member.seat]?.peer == member.peer
                && row.subject == member.peer
                && row.departure == Departure::Present)
                .then_some(row.unit_id)
        };
        match notice {
            Notice::Join(member) => {
                let subject = ready[member.seat]?;
                if subject.peer != member.peer || self.published[member.seat].is_some() {
                    return None;
                }
                let level = levels[member.seat]?;
                let unit_id = subject.unit_id.get();
                self.published[member.seat] = Some(Published {
                    subject: subject.peer,
                    unit_id,
                    departure: Departure::Present,
                    departure_event: None,
                    neutral_state_queued: false,
                });
                Some(ServerMessage::PlayerJoined(s2c::PlayerJoined {
                    unit_id,
                    class_id: subject.class_id,
                    name: subject.name.to_vec(),
                    level,
                    party_id: u16::MAX,
                    zero_1c: 0,
                    party_flags: 0,
                    guild_flags: 0,
                    guild_tag: vec![0, 0],
                }))
            }
            Notice::Assign(subject) => Some(ServerMessage::AssignParty(s2c::AssignParty {
                player_id: advertised(subject)?,
                party_id: u16::MAX,
            })),
            Notice::State(subject) => {
                let unit_id = advertised(subject)?;
                self.published[subject.seat].as_mut()?.neutral_state_queued = true;
                Some(ServerMessage::PlayerRelation(s2c::PlayerRelation {
                    unit_id,
                    party: 0,
                }))
            }
            Notice::Flags(from, to) => Some(ServerMessage::RelationUpdate(s2c::RelationUpdate {
                player_id: advertised(from)?,
                other_id: advertised(to)?,
                flags: 0,
            })),
            Notice::JoinAnnouncement { subject, text } => {
                advertised(subject)?;
                Some(ServerMessage::GameEvent(
                    GameEvent::Text {
                        event_type: 2,
                        color: 4,
                        param: 0,
                        param_byte: 0,
                        text,
                    }
                    .to_message(),
                ))
            }
        }
    }
}

fn membership_event_text(name: &[u8], account: &[u8; 16]) -> Option<[u8; 32]> {
    if name.is_empty() || name.len() >= 16 || name.contains(&0) {
        return None;
    }
    let mut text = [0; 32];
    text[..name.len()].copy_from_slice(name);
    text[16..].copy_from_slice(account);
    Some(text)
}

/// Membership queued to each written-ready connection, independently of room visibility.
#[derive(Default)]
pub(super) struct Roster {
    recipients: [Option<Recipient>; 2],
    // The account of each seat, as the join, leave and timeout events name it; empty unless
    // configured.
    event_accounts: [[u8; 16]; 2],
    // Queue the graceful leave's 0x5A after all cleanup output, including trade cancellation and
    // RemoveUnit.
    deferred_events: Option<Vec<PeerReply>>,
    // A lost connection's events staged since the last frame; they lead the frame's replies.
    dropped_events: Vec<PeerReply>,
    // Lost connections whose event went out before their departure.
    announced_drops: Vec<Peer>,
}

impl Roster {
    pub(super) fn configure_event_accounts(&mut self, accounts: [[u8; 16]; 2]) {
        self.event_accounts = accounts;
    }

    pub(super) fn defer_graceful_departure_events(&mut self) {
        self.deferred_events.get_or_insert_with(Vec::new);
    }

    /// Graceful departure events staged by the last `reconcile` when deferral is enabled.
    pub(super) fn take_graceful_departure_events(&mut self) -> Vec<PeerReply> {
        self.deferred_events
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// The lost-connection events staged since the last frame, counted in its budget.
    pub(super) fn take_dropped_events(&mut self) -> Vec<PeerReply> {
        std::mem::take(&mut self.dropped_events)
    }

    fn recipient(&self, peer: Peer) -> Option<(usize, &Recipient)> {
        let seat = super::character_slot_index(peer.identity).ok()?;
        let recipient = self.recipients[seat].as_ref().filter(|r| r.peer == peer)?;
        Some((seat, recipient))
    }

    /// This connection already entered the roster (its state 3 -> 4 membership was staged).
    pub(super) fn entered(&self, peer: Peer) -> bool {
        self.recipient(peer).is_some()
    }

    fn published_other_row(&self, source: Peer) -> Option<Published> {
        let (seat, viewer) = self.recipient(source)?;
        let own = viewer.published[seat]?;
        let other = viewer.published[1 - seat]?;
        (own.subject == source
            && own.departure == Departure::Present
            && other.departure == Departure::Present)
            .then_some(other)
    }

    /// The viewer has queued both membership rows for these generations.
    pub(super) fn published_other(&self, source: Peer) -> Option<(Peer, u32)> {
        let other = self.published_other_row(source)?;
        Some((other.subject, other.unit_id))
    }

    /// Party commands additionally require the directed neutral 8B.
    pub(super) fn actionable_other(&self, source: Peer) -> Option<(Peer, u32)> {
        let other = self.published_other_row(source)?;
        other
            .neutral_state_queued
            .then_some((other.subject, other.unit_id))
    }

    /// Action output follows this recipient's entire neutral admission stream.
    pub(super) fn seeds_complete(&self, viewer: Peer, other: Peer) -> bool {
        self.actionable_other(viewer)
            .is_some_and(|(peer, _)| peer == other)
            && self.recipient(viewer).is_some_and(|(_, recipient)| {
                recipient
                    .pending
                    .iter()
                    .all(|notice| matches!(notice, Notice::JoinAnnouncement { .. }))
            })
    }

    pub(super) fn unlink_with_party_reset(
        &mut self,
        peer: Peer,
        survivor: Option<Peer>,
        graceful_name: Option<&[u8]>,
    ) {
        let event = graceful_name
            .and_then(|name| departure_text(peer, name, &self.event_accounts))
            .map(DepartureEvent::Graceful);
        self.unlink_with_event(peer, survivor, event);
    }

    /// The server disconnected the client: the remaining players get the event of
    /// `event_type` with the name and the account ahead of the 0x5C.
    pub(super) fn unlink_disconnected(
        &mut self,
        peer: Peer,
        survivor: Option<Peer>,
        name: &[u8],
        event_type: u8,
    ) {
        // A connection already announced as lost has had its only event.
        let event = if self.announced_drops.contains(&peer) {
            None
        } else {
            departure_text(peer, name, &self.event_accounts)
                .map(|text| DepartureEvent::Disconnected(event_type, text))
        };
        self.unlink_with_event(peer, survivor, event);
    }

    /// A lost connection: the remaining players get the type 0 event with the character name
    /// and no account ahead of the 0x5C, whatever account the seat has.
    pub(super) fn unlink_dropped(&mut self, peer: Peer, survivor: Option<Peer>, name: &[u8]) {
        let event = if self.announced_drops.contains(&peer) {
            None
        } else {
            membership_event_text(name, &[0; 16]).map(DepartureEvent::Dropped)
        };
        self.unlink_with_event(peer, survivor, event);
    }

    /// A connection lost before its departure: each remaining player that lists it gets the
    /// type 0 event at once, ahead of the unit's removal, and the departure adds none.
    pub(super) fn announce_dropped(&mut self, peer: Peer, name: &[u8]) {
        if self.announced_drops.contains(&peer) {
            return;
        }
        let Some(text) = membership_event_text(name, &[0; 16]) else {
            return;
        };
        self.announced_drops.push(peer);
        for recipient in self.recipients.iter().flatten() {
            let lists = recipient.published.iter().flatten().any(|entry| {
                entry.subject == peer && entry.departure == Departure::Present
            });
            if recipient.peer != peer && lists {
                self.dropped_events.push(PeerReply {
                    to: recipient.peer.connection,
                    message: DepartureEvent::Dropped(text).message(),
                });
            }
        }
    }

    fn unlink_with_event(
        &mut self,
        peer: Peer,
        survivor: Option<Peer>,
        event: Option<DepartureEvent>,
    ) {
        self.announced_drops.retain(|&announced| announced != peer);
        let disbanded = survivor.filter(|&survivor| {
            self.actionable_other(survivor)
                .is_some_and(|(other, _)| other == peer)
        });
        for slot in &mut self.recipients {
            if slot
                .as_ref()
                .is_some_and(|recipient| recipient.peer == peer)
            {
                *slot = None;
                continue;
            }
            if let Some(recipient) = slot {
                recipient.pending.retain(|notice| !notice.mentions(peer));
                for entry in recipient.published.iter_mut().flatten() {
                    if entry.subject == peer && entry.departure == Departure::Present {
                        entry.departure = if Some(recipient.peer) == disbanded {
                            Departure::Disbanded
                        } else {
                            Departure::Left
                        };
                        entry.departure_event = event;
                    }
                }
            }
        }
    }

    #[cfg(test)]
    fn unlink(&mut self, peer: Peer) {
        self.unlink_with_party_reset(peer, None, None);
    }

    fn stage_admissions(
        &mut self,
        ready: &[Option<PeerSnapshot<'_>>; 2],
        levels: &[Option<u16>; 2],
    ) {
        let mut entered = [false; 2];
        let members: [Option<Member>; 2] = std::array::from_fn(|seat| {
            levels[seat]?;
            Some(Member {
                seat,
                peer: ready[seat]?.peer,
            })
        });
        for (seat, slot) in self.recipients.iter_mut().enumerate() {
            let Some(viewer) = ready[seat] else { continue };
            if slot.as_ref().is_none_or(|old| old.peer != viewer.peer) {
                entered[seat] = true;
                *slot = Some(Recipient {
                    peer: viewer.peer,
                    published: [None; 2],
                    pending: VecDeque::new(),
                });
            }
        }
        if entered == [false, false] {
            return;
        }
        // Capture the ready cohort even when this frame has no writer headroom.
        for (seat, slot) in self.recipients.iter_mut().enumerate() {
            let Some(viewer) = slot else { continue };
            if ready[seat].is_none() {
                continue;
            }
            for subject in [1 - seat, seat] {
                if (entered[seat] || entered[subject])
                    && let Some(member) = members[subject]
                {
                    viewer.pending.push_back(Notice::Join(member));
                }
            }
        }
        // When both seats become ready together, seed the first before the second.
        for entrant in 0..2 {
            if !entered[entrant] {
                continue;
            }
            let other = 1 - entrant;
            let incumbent = (!entered[other] || other < entrant)
                .then_some(members[other])
                .flatten();
            let own = members[entrant];
            let viewer = self.recipients[entrant]
                .as_mut()
                .expect("entrant installed");
            // Player-unit hash bucket order for these two fixed GUIDs is 1, 2.
            // Both directed list entries are installed on the first *distinct* visit.
            for seat in 0..2 {
                if seat == entrant {
                    if let Some(own) = own {
                        viewer.pending.push_back(Notice::Assign(own));
                        if other < entrant
                            && let Some(incumbent) = incumbent
                        {
                            viewer.pending.push_back(Notice::Flags(own, incumbent));
                        }
                    }
                } else if let Some(incumbent) = incumbent {
                    viewer.pending.push_back(Notice::Assign(incumbent));
                    if let Some(own) = own {
                        viewer.pending.push_back(Notice::State(incumbent));
                        viewer.pending.push_back(Notice::Flags(incumbent, own));
                    }
                }
            }
            if let (Some(own), Some(_)) = (own, incumbent) {
                self.recipients[other]
                    .as_mut()
                    .expect("incumbent installed")
                    .pending
                    .push_back(Notice::State(own));
            }
        }

        // Append after the neutral seeds. Only connections ready in this
        // observation receive the announcement. Later entrants get the roster row.
        for (seat, member) in members.into_iter().enumerate() {
            if !entered[seat] {
                continue;
            }
            let Some(subject) = member else { continue };
            let account = &self.event_accounts[seat];
            let name = ready[seat].expect("roster member is ready").name;
            let Some(text) = membership_event_text(name, account) else {
                continue;
            };
            for (recipient, observer) in self.recipients.iter_mut().zip(ready) {
                if observer.is_some() {
                    recipient
                        .as_mut()
                        .expect("ready recipient was installed")
                        .pending
                        .push_back(Notice::JoinAnnouncement { subject, text });
                }
            }
        }
    }

    pub(super) fn reconcile(
        &mut self,
        ready: [Option<PeerSnapshot<'_>>; 2],
        levels: [Option<u16>; 2],
        remaining: [usize; 2],
    ) -> Vec<PeerReply> {
        self.stage_admissions(&ready, &levels);
        let mut replies = Vec::new();
        for (seat, slot) in self.recipients.iter_mut().enumerate() {
            let Some(viewer) = ready[seat] else { continue };
            let recipient = slot.as_mut().expect("ready recipient was installed");
            let mut budget = remaining[seat];
            // Actual unlink, including a reused wire ID, precedes its replacement's rows.
            let other = 1 - seat;
            if let Some(old) = recipient.published[other]
                && old.departure != Departure::Present
            {
                let reset = old.departure == Departure::Disbanded;
                let required =
                    1 + 2 * usize::from(reset) + usize::from(old.departure_event.is_some());
                if budget < required {
                    continue;
                }
                // A disband refresh describes the still-loaded survivor. Capture the
                // exact row and its current level before publishing any part of the tail.
                let reset_row = if reset {
                    let Some(own) = recipient.published[seat].filter(|row| {
                        row.subject == viewer.peer && row.departure == Departure::Present
                    }) else {
                        continue;
                    };
                    let Some(level) = levels[seat] else { continue };
                    Some((own.unit_id, level))
                } else {
                    None
                };
                if let Some(event @ DepartureEvent::Disconnected(..)) = old.departure_event {
                    replies.push(PeerReply {
                        to: viewer.peer.connection,
                        message: event.message(),
                    });
                }
                // The lost connection's event goes out before the whole cleanup, the departed
                // unit's removal included.
                if let Some(event @ DepartureEvent::Dropped(_)) = old.departure_event {
                    self.dropped_events.push(PeerReply {
                        to: viewer.peer.connection,
                        message: event.message(),
                    });
                }
                replies.push(PeerReply {
                    to: viewer.peer.connection,
                    message: ServerMessage::PlayerLeft(s2c::PlayerLeft {
                        unit_id: old.unit_id,
                    }),
                });
                if let Some((unit_id, level)) = reset_row {
                    replies.push(PeerReply {
                        to: viewer.peer.connection,
                        message: ServerMessage::PartyInfo(s2c::PartyInfo {
                            unit_id,
                            party_id: u16::MAX,
                            level,
                            flags: 0,
                            party_flags: 1,
                        }),
                    });
                    replies.push(PeerReply {
                        to: viewer.peer.connection,
                        message: ServerMessage::AssignParty(s2c::AssignParty {
                            player_id: unit_id,
                            party_id: u16::MAX,
                        }),
                    });
                }
                // Broadcast event 3 after the 0x5C roster removal and party refresh.
                if let Some(event @ DepartureEvent::Graceful(_)) = old.departure_event {
                    let reply = PeerReply {
                        to: viewer.peer.connection,
                        message: event.message(),
                    };
                    match &mut self.deferred_events {
                        Some(deferred) => deferred.push(reply),
                        None => replies.push(reply),
                    }
                }
                recipient.published[other] = None;
                budget -= required;
            }
            while budget > 0 {
                let Some(notice) = recipient.pending.pop_front() else {
                    break;
                };
                if let Some(message) = recipient.next_message(notice, &ready, &levels) {
                    replies.push(PeerReply {
                        to: viewer.peer.connection,
                        message,
                    });
                    budget -= 1;
                }
            }
        }
        replies
    }
}

fn departure_text(peer: Peer, name: &[u8], accounts: &[[u8; 16]; 2]) -> Option<[u8; 32]> {
    let seat = super::character_slot_index(peer.identity).ok()?;
    membership_event_text(name, &accounts[seat])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multi_peer::{ConnectionId, PeerIdentity};
    use d2_gs::d2gs::Position;

    fn member(seat: u16, generation: u64) -> PeerSnapshot<'static> {
        PeerSnapshot {
            peer: Peer {
                identity: PeerIdentity(seat),
                connection: ConnectionId(generation),
            },
            unit_id: u32::from(seat).try_into().unwrap(),
            class_id: seat as u8,
            roster_level: None,
            name: if seat == 1 { b"A" } else { b"B" },
            position: Position {
                x: seat * 200,
                y: 1,
            },
        }
    }

    fn join_wire(name: u8, account: &[u8]) -> [u8; 40] {
        let mut wire = [0; 40];
        wire[..3].copy_from_slice(&[0x5a, 2, 4]);
        wire[8] = name;
        wire[24..24 + account.len()].copy_from_slice(account);
        wire
    }

    fn queued(rows: Vec<PeerReply>) -> Vec<(ConnectionId, u8, u32)> {
        rows.into_iter()
            .map(|reply| {
                let code = reply.message.opcode();
                let id = match reply.message {
                    ServerMessage::PlayerJoined(row) => row.unit_id,
                    ServerMessage::PlayerLeft(row) => row.unit_id,
                    ServerMessage::PlayerRelation(row) => row.unit_id,
                    ServerMessage::AssignParty(row) => row.player_id,
                    ServerMessage::RelationUpdate(row) => row.player_id,
                    ServerMessage::GameEvent(row) => {
                        let event = GameEvent::parse(&row);
                        let GameEvent::Text {
                            event_type: 2,
                            color: 4,
                            param: 0,
                            param_byte: 0,
                            text,
                        } = event else {
                            panic!("unexpected roster event {event:?}");
                        };
                        assert_eq!(text[1..], [0; 31]);
                        match text[0] {
                            b'A' => 1,
                            b'B' => 2,
                            name => panic!("unexpected join subject {name}"),
                        }
                    }
                    _ => panic!("unexpected roster output"),
                };
                (reply.to, code, id)
            })
            .collect()
    }

    #[test]
    fn game_roster_adds_peer_before_self_and_withdraws_only_after_exact_unlink() {
        let a = member(1, 21);
        let b = member(2, 22);
        let levels = [Some(19), Some(33)];
        let x = a.peer.connection;
        let y = b.peer.connection;
        let mut roster = Roster::default();
        let initial = roster.reconcile([Some(a), None], levels, [2, 2]);
        assert_eq!(initial.len(), 2);
        assert_eq!(initial[1].message.encode(), [0x8d, 1, 0, 0, 0, 0xff, 0xff]);
        assert_eq!(initial[0].to, x);
        assert_eq!(
            initial[0].message.encode(),
            [
                0x5b, 36, 0, 1, 0, 0, 0, 1, b'A', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 19,
                0, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        assert_eq!(
            queued(roster.reconcile([Some(a), None], levels, [1, 0])),
            [(x, 0x5a, 1)]
        );
        assert_eq!(
            queued(roster.reconcile([Some(a), Some(b)], levels, [2, 2])),
            [(x, 0x5b, 2), (x, 0x8b, 2), (y, 0x5b, 1), (y, 0x5b, 2)]
        );
        assert_eq!(
            queued(roster.reconcile([Some(a), Some(b)], levels, [1, 0])),
            [(x, 0x5a, 2)]
        );
        let seed = roster.reconcile([Some(a), Some(b)], levels, [8, 8]);
        assert!(seed.iter().all(|reply| reply.to == y));
        assert_eq!(
            seed.into_iter()
                .map(|reply| reply.message.encode())
                .collect::<Vec<_>>(),
            [
                vec![0x8d, 1, 0, 0, 0, 0xff, 0xff],
                vec![0x8b, 1, 0, 0, 0, 0],
                vec![0x8c, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0],
                vec![0x8d, 2, 0, 0, 0, 0xff, 0xff],
                vec![0x8c, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0],
                join_wire(b'B', b"").to_vec(),
            ]
        );
        let mut moved = b;
        moved.position = a.position;
        assert!(
            roster
                .reconcile([Some(a), Some(moved)], levels, [2, 2])
                .is_empty()
        );
        assert!(roster.reconcile([Some(a), None], levels, [2, 2]).is_empty());
        roster.unlink(member(2, 20).peer);
        assert!(roster.reconcile([Some(a), None], levels, [2, 2]).is_empty());
        roster.unlink(b.peer);
        let removed = roster.reconcile([Some(a), None], levels, [2, 2]);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].to, x);
        assert_eq!(removed[0].message.encode(), [0x5c, 2, 0, 0, 0]);
        assert!(roster.reconcile([Some(a), None], levels, [2, 2]).is_empty());
    }

    #[test]
    fn graceful_roster_departure_keeps_the_pair_before_a_reused_guid() {
        let a = member(1, 21);
        let b = member(2, 22);
        let next_b = member(2, 23);
        let levels = [Some(19), Some(33)];
        let mut roster = Roster::default();
        let mut account = [0; 16];
        account[..4].copy_from_slice(b"Beta");
        roster.configure_event_accounts([[0; 16], account]);

        roster.reconcile([Some(a), Some(b)], levels, [16, 16]);
        roster.unlink_with_party_reset(next_b.peer, None, Some(b.name));
        assert!(
            roster
                .reconcile([Some(a), Some(b)], levels, [16, 16])
                .is_empty()
        );

        roster.unlink_with_party_reset(b.peer, None, Some(b.name));
        roster.unlink(b.peer);
        assert!(
            roster
                .reconcile([Some(a), Some(next_b)], levels, [1, 0])
                .is_empty()
        );
        let replies = roster.reconcile([Some(a), Some(next_b)], levels, [2, 0]);
        assert_eq!(replies.len(), 2);
        assert!(replies.iter().all(|reply| reply.to == a.peer.connection));
        assert_eq!(replies[0].message.encode(), [0x5c, 2, 0, 0, 0]);
        let mut event = [0; 40];
        event[..9].copy_from_slice(&[0x5a, 3, 4, 0, 0, 0, 0, 0, b'B']);
        event[24..28].copy_from_slice(b"Beta");
        assert_eq!(replies[1].message.encode(), event);

        let next = roster.reconcile([Some(a), Some(next_b)], levels, [16, 16]);
        assert!(next.iter().all(|reply| reply.message.opcode() != 0x5c));
        let announcements: Vec<_> = next
            .iter()
            .filter(|reply| reply.message.opcode() == 0x5a)
            .map(|reply| (reply.to, reply.message.encode()))
            .collect();
        let joined = join_wire(b'B', b"Beta").to_vec();
        assert_eq!(
            announcements,
            [(a.peer.connection, joined.clone()), (next_b.peer.connection, joined)]
        );
        assert!(next.iter().any(|reply| matches!(
            &reply.message, ServerMessage::PlayerJoined(row)
                if reply.to == a.peer.connection && row.unit_id == 2
        )));
        roster.unlink(next_b.peer);
        let ordinary = roster.reconcile([Some(a), None], levels, [16, 16]);
        assert_eq!(ordinary.len(), 1);
        assert_eq!(ordinary[0].message.encode(), [0x5c, 2, 0, 0, 0]);
    }

    #[test]
    fn capacity_one_drains_unlink_before_same_guid_replacement_without_replaying_to_new_recipient()
    {
        let a = member(1, 31);
        let b = member(2, 32);
        let c = member(2, 33);
        let levels = [Some(11), Some(17)];
        let mut roster = Roster::default();
        let x = a.peer.connection;
        let y = b.peer.connection;
        // When both seats become ready together, each sees the other's row first. Seed A before
        // registering B with A as incumbent.
        assert_eq!(
            queued(roster.reconcile([Some(a), Some(b)], levels, [8, 8])),
            [
                (x, 0x5b, 2),
                (x, 0x5b, 1),
                (x, 0x8d, 1),
                (x, 0x8b, 2),
                (x, 0x5a, 1),
                (x, 0x5a, 2),
                (y, 0x5b, 1),
                (y, 0x5b, 2),
                (y, 0x8d, 1),
                (y, 0x8b, 1),
                (y, 0x8c, 1),
                (y, 0x8d, 2),
                (y, 0x8c, 2),
                (y, 0x5a, 1),
            ]
        );
        roster.unlink(b.peer);
        let ready = [Some(a), Some(c)];
        assert!(roster.reconcile(ready, levels, [0, 0]).is_empty());
        assert_eq!(
            queued(roster.reconcile(ready, levels, [1, 1])),
            [(a.peer.connection, 0x5c, 2), (c.peer.connection, 0x5b, 1)]
        );
        roster.unlink(b.peer); // An old retirement cannot erase the new recipient.
        assert_eq!(
            queued(roster.reconcile(ready, levels, [1, 1])),
            [(a.peer.connection, 0x5b, 2), (c.peer.connection, 0x5b, 2)]
        );
        assert_eq!(
            queued(roster.reconcile(ready, levels, [8, 8])),
            [
                (a.peer.connection, 0x8b, 2),
                (a.peer.connection, 0x5a, 2),
                (c.peer.connection, 0x8d, 1),
                (c.peer.connection, 0x8b, 1),
                (c.peer.connection, 0x8c, 1),
                (c.peer.connection, 0x8d, 2),
                (c.peer.connection, 0x8c, 2),
                (c.peer.connection, 0x5a, 2),
            ]
        );
        assert!(roster.reconcile(ready, levels, [2, 2]).is_empty());
    }

    #[test]
    fn unsupported_subject_can_receive_roster_and_unannounced_departures_produce_no_leave() {
        let a = member(1, 7);
        let b = member(2, 8);
        let mut roster = Roster::default();
        let ready = [Some(a), Some(b)];
        // B's level is unknown, but it can receive A. A's outgoing slot is full.
        assert_eq!(
            queued(roster.reconcile(ready, [Some(0), None], [0, 2])),
            [(b.peer.connection, 0x5b, 1), (b.peer.connection, 0x8d, 1)]
        );
        assert_eq!(
            queued(roster.reconcile(ready, [Some(0), None], [0, 1])),
            [(b.peer.connection, 0x5a, 1)]
        );
        roster.unlink(b.peer);
        assert_eq!(
            queued(roster.reconcile([Some(a), None], [Some(0), None], [2, 2])),
            [(a.peer.connection, 0x5b, 1), (a.peer.connection, 0x8d, 1)]
        );
        assert_eq!(
            queued(roster.reconcile([Some(a), None], [Some(0), None], [1, 0])),
            [(a.peer.connection, 0x5a, 1)]
        );
        let new_b = member(2, 9);
        // B has a known level this time, but retires before A can queue a row.
        assert!(
            roster
                .reconcile([Some(a), Some(new_b)], [Some(0), Some(17)], [0, 0])
                .is_empty()
        );
        roster.unlink(new_b.peer);
        assert!(
            roster
                .reconcile([Some(a), None], [Some(0), None], [2, 2])
                .is_empty()
        );
    }

    #[test]
    fn lower_guid_entrant_has_no_self_edge_before_the_distinct_player_visit() {
        let a = member(1, 41);
        let b = member(2, 42);
        let levels = [Some(11), Some(17)];
        let mut roster = Roster::default();
        let initial = roster.reconcile([None, Some(b)], levels, [8, 8]);
        assert_eq!(
            queued(initial),
            [
                (b.peer.connection, 0x5b, 2),
                (b.peer.connection, 0x8d, 2),
                (b.peer.connection, 0x5a, 2),
            ]
        );
        let ready = [Some(a), Some(b)];
        assert!(roster.reconcile(ready, levels, [0, 0]).is_empty());
        let mut first = Vec::new();
        let mut second = Vec::new();
        for _ in 0..7 {
            let frame = roster.reconcile(ready, levels, [1, 1]);
            assert!(
                frame
                    .iter()
                    .filter(|row| row.to == a.peer.connection)
                    .count()
                    <= 1
            );
            assert!(
                frame
                    .iter()
                    .filter(|row| row.to == b.peer.connection)
                    .count()
                    <= 1
            );
            for row in frame {
                if row.to == a.peer.connection {
                    first.push(row.message.encode());
                } else {
                    assert_eq!(row.to, b.peer.connection);
                    second.push(row.message.encode());
                }
            }
        }
        assert_eq!((first[0][0], first[0][3]), (0x5b, 2));
        assert_eq!((first[1][0], first[1][3]), (0x5b, 1));
        assert_eq!(
            first[2..],
            [
                vec![0x8d, 1, 0, 0, 0, 0xff, 0xff],
                vec![0x8d, 2, 0, 0, 0, 0xff, 0xff],
                vec![0x8b, 2, 0, 0, 0, 0],
                vec![0x8c, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0],
                join_wire(b'A', b"").to_vec(),
            ]
        );
        assert_eq!(second.len(), 3);
        assert_eq!((second[0][0], second[0][3]), (0x5b, 1));
        assert_eq!(second[1], [0x8b, 1, 0, 0, 0, 0]);
        assert_eq!(second[2], join_wire(b'A', b""));
        assert!(roster.reconcile(ready, levels, [8, 8]).is_empty());
    }

    #[test]
    fn unlink_prunes_stalled_facts_and_keeps_the_survivors_own_seed() {
        let a = member(1, 51);
        let b = member(2, 52);
        let replacement = member(1, 53);
        let levels = [Some(9), Some(7)];
        let mut roster = Roster::default();
        roster.reconcile([Some(a), None], levels, [8, 8]);
        // B has advertised both rows, but no relationship facts have been queued to its writer.
        roster.reconcile([Some(a), Some(b)], levels, [8, 2]);
        roster.unlink(a.peer);
        let ready = [Some(replacement), Some(b)];
        assert!(roster.reconcile(ready, levels, [0, 0]).is_empty());
        let mut rows = Vec::new();
        for _ in 0..5 {
            rows.extend(queued(roster.reconcile(ready, levels, [0, 1])));
        }
        assert_eq!(
            rows,
            [
                (b.peer.connection, 0x5c, 1),
                (b.peer.connection, 0x8d, 2),
                (b.peer.connection, 0x5a, 2),
                (b.peer.connection, 0x5b, 1),
                (b.peer.connection, 0x8b, 1),
            ]
        );
        roster.unlink(replacement.peer);
        // No message owed by the old destination is transferred to a later occupant.
        assert_eq!(
            queued(roster.reconcile([None, Some(b)], levels, [8, 8])),
            [(b.peer.connection, 0x5c, 1)]
        );
    }

    #[test]
    fn party_input_follows_queued_state_and_output_follows_the_last_seed() {
        let a = member(1, 61);
        let b = member(2, 62);
        let levels = [Some(19), Some(33)];
        let ready = [Some(a), Some(b)];
        let mut roster = Roster::default();
        roster.reconcile([Some(a), None], levels, [8, 8]);
        roster.reconcile(ready, levels, [0, 1]);
        // A lacks the counterpart row; B lacks its own row.
        assert_eq!(roster.published_other(a.peer), None);
        assert_eq!(roster.published_other(b.peer), None);
        roster.reconcile(ready, levels, [1, 1]);
        // Both directed toggles can address the peer before either neutral 8B.
        assert_eq!(roster.published_other(a.peer), Some((b.peer, 2)));
        assert_eq!(roster.published_other(b.peer), Some((a.peer, 1)));
        assert_eq!(roster.actionable_other(a.peer), None);
        assert_eq!(roster.actionable_other(b.peer), None);
        roster.reconcile(ready, levels, [1, 1]);
        assert_eq!(roster.actionable_other(a.peer), Some((b.peer, 2)));
        assert!(roster.seeds_complete(a.peer, b.peer));
        assert_eq!(roster.actionable_other(b.peer), None);
        roster.reconcile(ready, levels, [0, 1]);
        assert_eq!(roster.actionable_other(b.peer), Some((a.peer, 1)));
        assert!(!roster.seeds_complete(b.peer, a.peer));
        roster.reconcile(ready, levels, [0, 3]);
        assert!(roster.seeds_complete(b.peer, a.peer));
        assert_eq!(
            queued(roster.reconcile(ready, levels, [1, 1])),
            [(a.peer.connection, 0x5a, 2), (b.peer.connection, 0x5a, 2)]
        );
        let stale = member(1, 60).peer;
        assert_eq!(roster.published_other(stale), None);
        assert_eq!(roster.actionable_other(stale), None);
        assert!(!roster.seeds_complete(b.peer, stale));
        roster.unlink(b.peer);
        assert_eq!(roster.published_other(a.peer), None);
        assert_eq!(roster.published_other(b.peer), None);
        assert_eq!(roster.actionable_other(a.peer), None);
        assert_eq!(roster.actionable_other(b.peer), None);
    }

    #[test]
    fn allied_unlink_waits_for_the_whole_self_refresh_before_same_id_replacement() {
        let a = member(1, 71);
        let b = member(2, 72);
        let replacement = member(2, 73);
        let levels = [Some(37), Some(0)];
        let mut roster = Roster::default();
        roster.reconcile([Some(a), Some(b)], levels, [8, 8]);
        roster.unlink_with_party_reset(b.peer, Some(a.peer), None);
        roster.unlink_with_party_reset(b.peer, None, None); // Duplicate actual unlink cannot downgrade.
        let ready = [Some(a), Some(replacement)];
        for budget in 0..3 {
            assert!(roster.reconcile(ready, levels, [budget, 0]).is_empty());
            assert_eq!(roster.actionable_other(a.peer), None);
            assert!(!roster.seeds_complete(a.peer, replacement.peer));
        }
        let tail = roster.reconcile(ready, levels, [3, 0]);
        assert!(tail.iter().all(|row| row.to == a.peer.connection));
        assert_eq!(
            tail.into_iter()
                .map(|row| row.message.encode())
                .collect::<Vec<_>>(),
            [
                vec![0x5c, 2, 0, 0, 0],
                vec![0x75, 1, 0, 0, 0, 0xff, 0xff, 37, 0, 0, 0, 1, 0],
                vec![0x8d, 1, 0, 0, 0, 0xff, 0xff],
            ]
        );
        assert_eq!(
            queued(roster.reconcile(ready, levels, [1, 0])),
            [(a.peer.connection, 0x5b, 2)]
        );
        assert_eq!(roster.actionable_other(a.peer), None);
        assert_eq!(
            queued(roster.reconcile(ready, levels, [1, 0])),
            [(a.peer.connection, 0x8b, 2)]
        );
        assert_eq!(roster.actionable_other(a.peer), Some((replacement.peer, 2)));
        assert!(!roster.seeds_complete(a.peer, b.peer));
        assert_eq!(
            queued(roster.reconcile(ready, levels, [1, 0])),
            [(a.peer.connection, 0x5a, 2)]
        );
    }

    /// A graceful leave sends 0x5C and the survivor's party refresh before event 3. The egress
    /// host takes the event separately so all remaining cleanup output can precede it.
    #[test]
    fn graceful_disband_sends_the_leave_event_after_the_party_refresh() {
        let a = member(1, 91);
        let b = member(2, 92);
        let levels = [Some(37), Some(0)];
        let mut account = [0; 16];
        account[..4].copy_from_slice(b"Beta");
        let mut event = [0; 40];
        event[..9].copy_from_slice(&[0x5a, 3, 4, 0, 0, 0, 0, 0, b'B']);
        event[24..28].copy_from_slice(b"Beta");
        let tail = [
            vec![0x5c, 2, 0, 0, 0],
            vec![0x75, 1, 0, 0, 0, 0xff, 0xff, 37, 0, 0, 0, 1, 0],
            vec![0x8d, 1, 0, 0, 0, 0xff, 0xff],
        ];
        for deferred in [false, true] {
            let mut roster = Roster::default();
            roster.configure_event_accounts([[0; 16], account]);
            if deferred {
                roster.defer_graceful_departure_events();
            }
            roster.reconcile([Some(a), Some(b)], levels, [8, 8]);
            roster.unlink_with_party_reset(b.peer, Some(a.peer), Some(b.name));
            // The whole tail, event included, waits for its budget.
            assert!(roster.reconcile([Some(a), None], levels, [3, 0]).is_empty());
            let replies = roster.reconcile([Some(a), None], levels, [4, 0]);
            assert!(replies.iter().all(|reply| reply.to == a.peer.connection));
            let mut wire: Vec<_> = replies.iter().map(|reply| reply.message.encode()).collect();
            let events = roster.take_graceful_departure_events();
            assert_eq!(events.len(), usize::from(deferred));
            assert!(events.iter().all(|reply| reply.to == a.peer.connection));
            wire.extend(events.iter().map(|reply| reply.message.encode()));
            let mut expected = tail.to_vec();
            expected.push(event.to_vec());
            assert_eq!(wire, expected, "deferred: {deferred}");
            assert!(roster.take_graceful_departure_events().is_empty());
        }
    }

    /// Announce a disconnect with the name and account before 0x5C for both timeout type 0 and
    /// command type 3.
    #[test]
    fn a_server_disconnect_names_the_account_with_its_type_before_the_removal() {
        let a = member(1, 71);
        let b = member(2, 72);
        let levels = [Some(5), Some(6)];
        let mut account = [0; 16];
        account[..4].copy_from_slice(b"Beta");
        for event_type in [0, 3] {
            let mut roster = Roster::default();
            roster.configure_event_accounts([[0; 16], account]);
            roster.reconcile([Some(a), Some(b)], levels, [16, 16]);
            roster.unlink_disconnected(b.peer, None, b.name, event_type);
            let replies = roster.reconcile([Some(a), None], levels, [16, 0]);
            assert!(replies.iter().all(|reply| reply.to == a.peer.connection));
            let wire: Vec<_> = replies.iter().map(|reply| reply.message.encode()).collect();
            let mut event = [0; 40];
            event[..9].copy_from_slice(&[0x5a, event_type, 4, 0, 0, 0, 0, 0, b'B']);
            event[24..28].copy_from_slice(b"Beta");
            assert_eq!(wire, [event.to_vec(), vec![0x5c, 2, 0, 0, 0]], "type {event_type}");
            assert!(roster.take_graceful_departure_events().is_empty());
        }

        // A connection already announced as lost gets no second event.
        let mut roster = Roster::default();
        roster.configure_event_accounts([[0; 16], account]);
        roster.reconcile([Some(a), Some(b)], levels, [16, 16]);
        roster.announce_dropped(b.peer, b.name);
        assert_eq!(roster.take_dropped_events().len(), 1);
        roster.unlink_disconnected(b.peer, None, b.name, 0);
        let replies = roster.reconcile([Some(a), None], levels, [16, 0]);
        let wire: Vec<_> = replies.iter().map(|reply| reply.message.encode()).collect();
        assert_eq!(wire, [vec![0x5c, 2, 0, 0, 0]]);
        assert!(roster.take_dropped_events().is_empty());
    }

    #[test]
    fn losing_the_survivor_discards_its_pending_disband_refresh() {
        let a = member(1, 81);
        let b = member(2, 82);
        let levels = [Some(0), Some(17)];
        let mut roster = Roster::default();
        roster.reconcile([Some(a), Some(b)], levels, [8, 8]);
        roster.unlink_with_party_reset(a.peer, Some(b.peer), None);
        assert!(roster.reconcile([None, Some(b)], levels, [0, 2]).is_empty());
        roster.unlink_with_party_reset(b.peer, None, None);
        let new_b = member(2, 83);
        let ready = [None, Some(new_b)];
        assert_eq!(
            queued(roster.reconcile(ready, levels, [8, 8])),
            [
                (new_b.peer.connection, 0x5b, 2),
                (new_b.peer.connection, 0x8d, 2),
                (new_b.peer.connection, 0x5a, 2),
            ]
        );
        assert_eq!(roster.actionable_other(new_b.peer), None);
    }
}
