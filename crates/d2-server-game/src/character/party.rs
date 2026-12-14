use std::{collections::VecDeque, num::NonZeroU32};

use d2_gs::{d2gs_events::{EVENT_PARTY_SCREEN, GameEvent, PartyScreenEvent}, party_roster::{NO_PARTY, PartyAction, RelationKind, relation}};

use super::{Peer, PeerReply, ServerMessage, c2s, s2c};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Member {
    pub(super) peer: Peer,
    pub(super) unit_id: NonZeroU32,
    pub(super) level: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Handle {
    peer: Peer,
    unit_id: NonZeroU32,
}

impl Member {
    pub(super) fn from_snapshot(subject: super::PeerSnapshot<'_>) -> Option<Self> {
        Some(Self {
            peer: subject.peer,
            unit_id: subject.unit_id,
            level: subject.roster_level?,
        })
    }

    fn handle(self) -> Handle {
        Handle {
            peer: self.peer,
            unit_id: self.unit_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Neutral,
    Invited { from: Handle, to: Handle },
    Allied { pair: [Handle; 2], id: u16 },
}

impl Phase {
    fn visible_state(self, author: Handle, other: Handle) -> u8 {
        match self {
            Self::Invited { from, to } if from == author && to == other => 4,
            Self::Invited { from, to } if from == other && to == author => 2,
            Self::Allied { pair, .. } if pair.contains(&author) && pair.contains(&other) => 1,
            _ => 0,
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Party {
        action: PartyAction,
        eligible_at_stage: bool,
    },
    Relation {
        mask: u16,
        on: bool,
    },
}

impl Action {
    fn is_relation(self) -> bool {
        matches!(self, Self::Relation { .. })
    }
}

#[derive(Clone, Copy)]
struct Intent {
    author: Handle,
    other: Handle,
    action: Action,
}

#[derive(Clone, Copy)]
struct DirectedFlags {
    pair: [Handle; 2],
    outgoing: [u16; 2],
}

type ReplyGroups = [Vec<ServerMessage>; 2];

struct Transition {
    phase: Phase,
    groups: ReplyGroups,
}

/// Party and relation state for the two fixed, prepared owners.
pub(super) struct Party {
    phase: Phase,
    next_id: u16,
    relations: Option<DirectedFlags>,
    pending: VecDeque<Intent>,
}

impl Default for Party {
    fn default() -> Self {
        Self {
            phase: Phase::Neutral,
            next_id: 3,
            relations: None,
            pending: VecDeque::new(),
        }
    }
}

impl Party {
    pub(super) fn assignment_info(
        &self,
        viewer: super::PeerSnapshot<'_>,
        subject: super::PeerSnapshot<'_>,
    ) -> Option<ServerMessage> {
        let subject = Member::from_snapshot(subject)?;
        let viewer = Handle {
            peer: viewer.peer,
            unit_id: viewer.unit_id,
        };
        let target = subject.handle();
        let party_id = match self.phase {
            Phase::Allied { pair, id } if pair.contains(&target) => id,
            _ => NO_PARTY,
        };
        Some(roster_update(
            subject,
            party_id,
            self.directed_flags([viewer, target])[0],
            u16::from(self.phase.visible_state(viewer, target)),
        ))
    }

    /// Stage an action against the exact peer already advertised to this sender.
    /// The client waits for a party-state reply before issuing another request.
    pub(super) fn stage(&mut self, author: Member, other: Member, command: &c2s::Party) {
        let action = match command.action {
            6 => PartyAction::Invite,
            7 => PartyAction::Cancel,
            8 => PartyAction::Accept,
            9 => PartyAction::Leave,
            _ => return,
        };
        // Leave acts on the sender after resolving either current player as the target.
        let target_matches = command.player_id == other.unit_id.get()
            || (action == PartyAction::Leave && command.player_id == author.unit_id.get());
        if !target_matches {
            return;
        }

        // Earlier inputs in this batch cannot make a party action eligible.
        let required = action.required_state().unwrap_or(1);
        let eligible_at_stage =
            u16::from(self.phase.visible_state(author.handle(), other.handle())) == required;
        self.stage_action(
            author,
            other,
            Action::Party {
                action,
                eligible_at_stage,
            },
        );
    }

    pub(super) fn stage_relation(
        &mut self,
        author: Member,
        other: Member,
        command: &c2s::SquelchHostile,
    ) {
        let Some(kind) = RelationKind::from_code(command.relation) else {
            return;
        };
        if command.player_id != other.unit_id.get() || command.toggle > 1 {
            return;
        }
        let on = command.toggle == 1;
        if on && kind == RelationKind::Hostile && matches!(self.phase, Phase::Allied { .. }) {
            return;
        }
        self.stage_action(
            author,
            other,
            Action::Relation {
                mask: kind.flag(),
                on,
            },
        );
    }

    fn stage_action(&mut self, author: Member, other: Member, action: Action) {
        // Each client can have one request in flight from each family.
        if author.peer.identity == other.peer.identity
            || author.unit_id == other.unit_id
            || self.pending.len() == 4
            || self.pending.iter().any(|intent| {
                intent.author.peer == author.peer
                    && intent.action.is_relation() == action.is_relation()
            })
        {
            return;
        }
        self.pending.push_back(Intent {
            author: author.handle(),
            other: other.handle(),
            action,
        });
    }

    /// The budget preview discounts queued disables for these exact edges.
    /// Delivery uses committed flags only.
    pub(super) fn foreign_overhead_blocked(
        &self,
        viewer: Member,
        speaker: Member,
        include_pending_clears: bool,
    ) -> bool {
        let pair = [viewer.handle(), speaker.handle()];
        let outgoing = self.directed_flags(pair);
        for (seat, mask) in [relation::SQUELCH, relation::IGNORE]
            .into_iter()
            .enumerate()
        {
            if outgoing[seat] & mask == 0 {
                continue;
            }
            let pending_clear = include_pending_clears
                && self.pending.iter().any(|intent| {
                    let Action::Relation {
                        mask: bit,
                        on: false,
                    } = intent.action
                    else {
                        return false;
                    };
                    bit == mask && intent.author == pair[seat] && intent.other == pair[1 - seat]
                });
            if !pending_clear {
                return true;
            }
        }
        false
    }

    fn directed_flags(&self, pair: [Handle; 2]) -> [u16; 2] {
        let Some(relations) = self.relations else {
            return [0; 2];
        };
        if relations.pair == pair {
            relations.outgoing
        } else if relations.pair == [pair[1], pair[0]] {
            [relations.outgoing[1], relations.outgoing[0]]
        } else {
            [0; 2]
        }
    }

    /// Process in host input order after terminal decisions and neutral roster seeds.
    /// A transition is queued only when its whole group fits for both recipients.
    /// Reports whether the ordered replies include a committed relation group.
    pub(super) fn reconcile(
        &mut self,
        ready: [Option<Member>; 2],
        seeds_complete: [bool; 2],
        mut remaining: [usize; 2],
    ) -> (Vec<PeerReply>, bool) {
        let [Some(first), Some(second)] = ready else {
            return (Vec::new(), false);
        };
        let seats = [first, second];
        let handles = seats.map(Member::handle);
        let mut replies = Vec::new();
        let mut relation_committed = false;
        while let Some(intent) = self.pending.front().copied() {
            let Some(seat) = handles.iter().position(|&handle| handle == intent.author) else {
                self.pending.pop_front();
                continue;
            };
            if handles[1 - seat] != intent.other {
                self.pending.pop_front();
                continue;
            }
            if seeds_complete != [true, true] {
                break;
            }

            let mut outgoing = self.directed_flags(handles);
            let transition = match intent.action {
                Action::Party {
                    action,
                    eligible_at_stage,
                } => self.plan_party(seats, seat, action, eligible_at_stage, outgoing),
                Action::Relation {
                    mask: relation::HOSTILE,
                    on,
                } => {
                    let Some(groups) =
                        toggle_hostility(self.phase, seats, seat, on, &mut outgoing)
                    else {
                        self.pending.pop_front();
                        continue;
                    };
                    Transition {
                        phase: self.phase,
                        groups,
                    }
                }
                Action::Relation { mask, on } => Transition {
                    phase: self.phase,
                    groups: toggle_relation(self.phase, seats, seat, mask, on, &mut outgoing),
                },
            };
            if transition
                .groups
                .iter()
                .zip(remaining)
                .any(|(group, capacity)| group.len() > capacity)
            {
                break;
            }
            for (index, group) in transition.groups.into_iter().enumerate() {
                remaining[index] -= group.len();
                replies.extend(group.into_iter().map(|message| PeerReply {
                    to: seats[index].peer.connection,
                    message,
                }));
            }
            if matches!(transition.phase, Phase::Allied { .. }) && self.phase != transition.phase {
                // Both 0xffff and IDs below 3 are reserved.
                self.next_id = if self.next_id == NO_PARTY - 1 {
                    3
                } else {
                    self.next_id + 1
                };
            }
            self.phase = transition.phase;
            self.relations = (outgoing != [0; 2]).then_some(DirectedFlags {
                pair: handles,
                outgoing,
            });
            relation_committed |= intent.action.is_relation();
            self.pending.pop_front();
        }
        (replies, relation_committed)
    }

    /// The party ID of this exact member, or none outside a party.
    pub(super) fn party_id(&self, peer: Peer, unit_id: NonZeroU32) -> Option<u16> {
        match self.phase {
            Phase::Allied { pair, id } if pair.contains(&Handle { peer, unit_id }) => Some(id),
            _ => None,
        }
    }

    /// Return the exact allied survivor whose roster withdrawal needs a self reset.
    pub(super) fn unlink(&mut self, peer: Peer) -> Option<Peer> {
        self.pending
            .retain(|intent| intent.author.peer != peer && intent.other.peer != peer);
        if self
            .relations
            .is_some_and(|relations| relations.pair.iter().any(|member| member.peer == peer))
        {
            self.relations = None;
        }
        match self.phase {
            Phase::Invited { from, to } if from.peer == peer || to.peer == peer => {
                self.phase = Phase::Neutral;
                None
            }
            Phase::Allied { pair, .. } => {
                let seat = pair.iter().position(|member| member.peer == peer)?;
                self.phase = Phase::Neutral;
                Some(pair[1 - seat].peer)
            }
            _ => None,
        }
    }

    fn plan_party(
        &self,
        seats: [Member; 2],
        seat: usize,
        action: PartyAction,
        eligible_at_stage: bool,
        outgoing: [u16; 2],
    ) -> Transition {
        let other_seat = 1 - seat;
        let author = seats[seat];
        let other = seats[other_seat];
        let author_handle = author.handle();
        let other_handle = other.handle();
        let mut groups = [Vec::new(), Vec::new()];
        let phase = match (self.phase, action, eligible_at_stage) {
            (Phase::Neutral, PartyAction::Invite, true) => {
                groups[other_seat].push(event(author, PartyScreenEvent::ReceivedInvite));
                Phase::Invited {
                    from: author_handle,
                    to: other_handle,
                }
            }
            (Phase::Invited { from, to }, PartyAction::Cancel, true)
                if from == author_handle && to == other_handle =>
            {
                groups[other_seat].push(event(author, PartyScreenEvent::InvitationCancelled));
                Phase::Neutral
            }
            (Phase::Invited { from, to }, PartyAction::Accept, true)
                if from == other_handle && to == author_handle =>
            {
                return Transition {
                    phase: Phase::Allied {
                        pair: seats.map(Member::handle),
                        id: self.next_id,
                    },
                    groups: accepted(seats, seat, self.next_id, outgoing),
                };
            }
            (Phase::Allied { pair, id }, PartyAction::Leave, true)
                if pair.contains(&author_handle) && pair.contains(&other_handle) =>
            {
                return Transition {
                    phase: Phase::Neutral,
                    groups: left(seats, seat, id, outgoing),
                };
            }
            (_, PartyAction::Leave, _) => {
                return Transition {
                    phase: self.phase,
                    groups,
                };
            }
            // A competing ordinary request can arrive with an earlier view of the pair.
            // Refresh both observations so a waiting client can release its request.
            _ => self.phase,
        };
        groups[seat].push(state(
            other,
            phase.visible_state(author_handle, other_handle),
        ));
        groups[other_seat].push(state(
            author,
            phase.visible_state(other_handle, author_handle),
        ));
        Transition { phase, groups }
    }
}

fn event(subject: Member, kind: PartyScreenEvent) -> ServerMessage {
    ServerMessage::GameEvent(
        GameEvent::Text {
            event_type: EVENT_PARTY_SCREEN,
            color: kind.color(),
            param: subject.unit_id.get(),
            param_byte: kind.code(),
            text: [0; 32],
        }
        .to_message(),
    )
}

fn state(subject: Member, party: u8) -> ServerMessage {
    ServerMessage::PlayerRelation(s2c::PlayerRelation {
        unit_id: subject.unit_id.get(),
        party,
    })
}

fn assignment(subject: Member, party_id: u16) -> ServerMessage {
    ServerMessage::AssignParty(s2c::AssignParty {
        player_id: subject.unit_id.get(),
        party_id,
    })
}

fn flags(from: Member, to: Member, flags: u16) -> ServerMessage {
    ServerMessage::RelationUpdate(s2c::RelationUpdate {
        player_id: from.unit_id.get(),
        other_id: to.unit_id.get(),
        flags,
    })
}

fn roster_update(subject: Member, party_id: u16, flags: u16, party_flags: u16) -> ServerMessage {
    ServerMessage::PartyInfo(s2c::PartyInfo {
        unit_id: subject.unit_id.get(),
        party_id,
        level: subject.level,
        flags,
        party_flags,
    })
}

fn toggle_relation(
    phase: Phase,
    seats: [Member; 2],
    author: usize,
    mask: u16,
    on: bool,
    outgoing: &mut [u16; 2],
) -> ReplyGroups {
    // Compare the masked bit with the raw 0/1 toggle. Repeated enable broadcasts again. Disabling
    // an already clear bit only refreshes 0x75.
    let publish_flags = outgoing[author] & mask != u16::from(on);
    if on {
        outgoing[author] |= mask;
    } else {
        outgoing[author] &= !mask;
    }

    let handles = seats.map(Member::handle);
    let party_id = match phase {
        Phase::Allied { pair, id } if pair == handles => id,
        _ => NO_PARTY,
    };
    std::array::from_fn(|seat| {
        let mut group = Vec::new();
        if publish_flags {
            group.push(flags(seats[author], seats[1 - author], outgoing[author]));
        }
        group.push(roster_update(
            seats[1 - seat],
            party_id,
            outgoing[seat],
            u16::from(phase.visible_state(handles[seat], handles[1 - seat])),
        ));
        group
    })
}

fn toggle_hostility(
    phase: Phase,
    seats: [Member; 2],
    author: usize,
    on: bool,
    outgoing: &mut [u16; 2],
) -> Option<ReplyGroups> {
    let mask = relation::HOSTILE;
    let was_hostile = outgoing[author] & mask != 0;
    if on == was_hostile || (on && matches!(phase, Phase::Allied { .. })) {
        return None;
    }

    let other = 1 - author;
    let source = seats[author];
    let target = seats[other];
    let mut broadcast = Vec::new();
    let kind = if on {
        outgoing[author] |= mask;
        outgoing[other] |= mask;
        broadcast.push(flags(source, target, outgoing[author]));
        broadcast.push(flags(target, source, outgoing[other]));
        PartyScreenEvent::Hostile
    } else {
        outgoing[author] &= !mask;
        broadcast.push(flags(source, target, outgoing[author]));
        PartyScreenEvent::NoLongerHostile
    };
    let mut groups = [broadcast.clone(), broadcast];
    groups[other].push(event(source, kind));
    Some(groups)
}

fn by_unit_id(seats: [Member; 2]) -> [usize; 2] {
    if seats[0].unit_id < seats[1].unit_id {
        [0, 1]
    } else {
        [1, 0]
    }
}

fn accepted(seats: [Member; 2], acceptor: usize, id: u16, outgoing: [u16; 2]) -> ReplyGroups {
    let inviter = 1 - acceptor;
    let [accepted_by, invited_by] = [seats[acceptor], seats[inviter]];
    // Membership additions precede the participant-specific party refreshes.
    let mut groups = std::array::from_fn(|_| {
        vec![
            assignment(invited_by, id),
            assignment(accepted_by, id),
            flags(accepted_by, invited_by, outgoing[acceptor]),
            flags(invited_by, accepted_by, outgoing[inviter]),
        ]
    });
    groups[acceptor].push(state(invited_by, 1));
    groups[acceptor].push(event(invited_by, PartyScreenEvent::NowAllied));
    // The prepared pair's fixed wire IDs are visited in ascending bucket order.
    for seat in by_unit_id(seats) {
        let subject = seats[seat];
        if seat == inviter {
            groups[seat].push(event(accepted_by, PartyScreenEvent::JoinedParty));
        }
        groups[seat].push(state(seats[1 - seat], 1));
        for group in &mut groups {
            group.push(assignment(subject, id));
        }
    }
    groups
}

fn left(seats: [Member; 2], leaver: usize, id: u16, outgoing: [u16; 2]) -> ReplyGroups {
    let survivor = 1 - leaver;
    let mut groups = [Vec::new(), Vec::new()];
    groups[survivor].push(event(seats[leaver], PartyScreenEvent::LeftParty));
    // The first roster refresh observes the survivor still in the party.
    // The second follows disbanding the now-single-member party.
    for (subject_seat, observer_party) in [(leaver, id), (survivor, NO_PARTY)] {
        let subject = seats[subject_seat];
        for seat in by_unit_id(seats) {
            if seat == subject_seat {
                groups[seat].push(roster_update(subject, NO_PARTY, 0, 1));
            } else {
                groups[seat].push(roster_update(subject, NO_PARTY, outgoing[seat], 0));
                groups[subject_seat].push(roster_update(
                    seats[seat],
                    observer_party,
                    outgoing[subject_seat],
                    u16::from(observer_party != NO_PARTY),
                ));
            }
        }
        groups[subject_seat].push(assignment(subject, NO_PARTY));
    }
    groups
}

#[cfg(test)]
#[path = "party_hostility_tests.rs"]
mod party_hostility_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    fn member(unit: u16, generation: u64, level: u16) -> Member {
        Member {
            peer: Peer {
                identity: PeerIdentity(unit),
                connection: ConnectionId(generation),
            },
            unit_id: NonZeroU32::new(u32::from(unit)).unwrap(),
            level,
        }
    }

    fn stage(party: &mut Party, from: Member, other: Member, action: PartyAction) {
        let target = if action == PartyAction::Leave {
            from
        } else {
            other
        };
        party.stage(
            from,
            other,
            &c2s::Party {
                action: action.code(),
                player_id: target.unit_id.get(),
            },
        );
    }

    fn batches(party: &mut Party, seats: [Member; 2], remaining: [usize; 2]) -> [Vec<Vec<u8>>; 2] {
        let mut batches = [Vec::new(), Vec::new()];
        let (replies, _) = party.reconcile(seats.map(Some), [true; 2], remaining);
        for reply in replies {
            let seat = seats
                .iter()
                .position(|m| m.peer.connection == reply.to)
                .unwrap();
            batches[seat].push(reply.message.encode());
        }
        batches
    }

    fn bytes(opcode: u8, unit: u8, tail: &[u8]) -> Vec<u8> {
        let mut output = vec![opcode, unit, 0, 0, 0];
        output.extend_from_slice(tail);
        output
    }

    fn event_bytes(unit: u8, code: u8, color: u8) -> Vec<u8> {
        let mut output = vec![0x5a, 7, color, unit, 0, 0, 0, code];
        output.resize(40, 0);
        output
    }

    #[test]
    fn party_id_names_only_the_exact_allied_pair() {
        let a = member(1, 11, 99);
        let b = member(2, 12, 30);
        let seats = [a, b];
        let mut party = Party::default();
        assert_eq!(party.party_id(a.peer, a.unit_id), None);
        stage(&mut party, a, b, PartyAction::Invite);
        batches(&mut party, seats, [16; 2]);
        assert_eq!(party.party_id(a.peer, a.unit_id), None);
        stage(&mut party, b, a, PartyAction::Accept);
        batches(&mut party, seats, [16; 2]);
        let id = party.party_id(a.peer, a.unit_id);
        assert!(id.is_some());
        assert_eq!(party.party_id(b.peer, b.unit_id), id);
        let replacement = member(2, 13, 30);
        assert_eq!(party.party_id(replacement.peer, replacement.unit_id), None);
        assert_eq!(party.unlink(b.peer), Some(a.peer));
        assert_eq!(party.party_id(a.peer, a.unit_id), None);
    }

    #[test]
    fn paired_party_emits_the_ordered_recipient_groups() {
        let a = member(1, 11, 99);
        let b = member(2, 12, 30);
        let seats = [a, b];
        let room = [9, 9];
        let mut party = Party::default();

        stage(&mut party, a, b, PartyAction::Invite);
        assert_eq!(
            batches(&mut party, seats, room),
            [
                vec![bytes(0x8b, 2, &[4])],
                vec![event_bytes(1, 5, 2), bytes(0x8b, 1, &[2])],
            ],
        );

        stage(&mut party, a, b, PartyAction::Cancel);
        assert_eq!(
            batches(&mut party, seats, room),
            [
                vec![bytes(0x8b, 2, &[0])],
                vec![event_bytes(1, 6, 9), bytes(0x8b, 1, &[0])],
            ],
        );

        stage(&mut party, a, b, PartyAction::Invite);
        batches(&mut party, seats, room);
        stage(&mut party, b, a, PartyAction::Accept);
        let mut expected = [
            vec![
                bytes(0x8d, 1, &[3, 0]),
                bytes(0x8d, 2, &[3, 0]),
                bytes(0x8c, 2, &[1, 0, 0, 0, 0, 0]),
                bytes(0x8c, 1, &[2, 0, 0, 0, 0, 0]),
            ],
            Vec::new(),
        ];
        expected[1] = expected[0].clone();
        expected[0].extend([
            event_bytes(2, 7, 2),
            bytes(0x8b, 2, &[1]),
            bytes(0x8d, 1, &[3, 0]),
            bytes(0x8d, 2, &[3, 0]),
        ]);
        expected[1].extend([
            bytes(0x8b, 1, &[1]),
            event_bytes(1, 8, 2),
            bytes(0x8d, 1, &[3, 0]),
            bytes(0x8b, 1, &[1]),
            bytes(0x8d, 2, &[3, 0]),
        ]);
        assert_eq!(batches(&mut party, seats, room), expected);
        assert_eq!(party.next_id, 4);

        party.stage(
            b,
            a,
            &c2s::Party {
                action: 9,
                player_id: 3,
            },
        );
        assert!(batches(&mut party, seats, room).iter().all(Vec::is_empty));
        // The retained Leave targets the current partner. The sender still leaves.
        party.stage(
            b,
            a,
            &c2s::Party {
                action: 9,
                player_id: 1,
            },
        );
        let neutral_b = bytes(0x75, 2, &[0xff, 0xff, 30, 0, 0, 0, 0, 0]);
        assert_eq!(
            batches(&mut party, seats, room),
            [
                vec![
                    event_bytes(2, 9, 9),
                    neutral_b.clone(),
                    bytes(0x75, 1, &[0xff, 0xff, 99, 0, 0, 0, 1, 0]),
                    neutral_b,
                    bytes(0x8d, 1, &[0xff, 0xff]),
                ],
                vec![
                    bytes(0x75, 1, &[3, 0, 99, 0, 0, 0, 1, 0]),
                    bytes(0x75, 2, &[0xff, 0xff, 30, 0, 0, 0, 1, 0]),
                    bytes(0x8d, 2, &[0xff, 0xff]),
                    bytes(0x75, 1, &[0xff, 0xff, 99, 0, 0, 0, 0, 0]),
                ],
            ],
        );
        assert_eq!(party.phase, Phase::Neutral);
    }

    #[test]
    fn prior_party_phase_and_complete_capacity_control_conflicting_actions() {
        let a = member(1, 11, 20);
        let b = member(2, 12, 30);
        let seats = [a, b];
        let mut party = Party::default();

        // Intake may observe the sender's edge before both neutral batches are done.
        stage(&mut party, a, b, PartyAction::Invite);
        stage(&mut party, b, a, PartyAction::Accept);
        let (replies, committed) = party.reconcile(seats.map(Some), [true, false], [20; 2]);
        assert!(replies.is_empty());
        assert!(!committed);
        assert!(batches(&mut party, seats, [1, 1]).iter().all(Vec::is_empty));
        assert_eq!(party.phase, Phase::Neutral);
        assert_eq!(party.pending.len(), 2);
        // Current-batch Invite cannot make the already staged Accept eligible.
        assert_eq!(
            batches(&mut party, seats, [2, 3]),
            [
                vec![bytes(0x8b, 2, &[4]); 2],
                vec![
                    event_bytes(1, 5, 2),
                    bytes(0x8b, 1, &[2]),
                    bytes(0x8b, 1, &[2])
                ],
            ],
        );

        // Both intents were actionable before the frame. The first takes effect.
        stage(&mut party, a, b, PartyAction::Cancel);
        stage(&mut party, b, a, PartyAction::Accept);
        assert_eq!(
            batches(&mut party, seats, [2, 3]),
            [
                vec![bytes(0x8b, 2, &[0]); 2],
                vec![
                    event_bytes(1, 6, 9),
                    bytes(0x8b, 1, &[0]),
                    bytes(0x8b, 1, &[0])
                ],
            ],
        );
        assert_eq!(party.next_id, 3);

        stage(&mut party, b, a, PartyAction::Invite);
        stage(&mut party, a, b, PartyAction::Invite);
        // At most one intent per active author, in the order it reached the host.
        stage(&mut party, a, b, PartyAction::Invite);
        assert_eq!(party.pending.len(), 2);
        assert_eq!(
            batches(&mut party, seats, [3, 2]),
            [
                vec![
                    event_bytes(2, 5, 2),
                    bytes(0x8b, 2, &[2]),
                    bytes(0x8b, 2, &[2])
                ],
                vec![bytes(0x8b, 1, &[4]); 2],
            ],
        );
        stage(&mut party, a, b, PartyAction::Accept);
        stage(&mut party, b, a, PartyAction::Cancel);
        assert!(
            batches(&mut party, seats, [8, 20])
                .iter()
                .all(Vec::is_empty)
        );
        assert_eq!(party.next_id, 3);
        let result = batches(&mut party, seats, [10, 9]);
        assert_eq!(result.each_ref().map(Vec::len), [10, 9]);
        assert_eq!(result[0].last(), Some(&bytes(0x8b, 2, &[1])));
        assert_eq!(result[1].last(), Some(&bytes(0x8b, 1, &[1])));
        assert_eq!(party.next_id, 4);

        stage(&mut party, a, b, PartyAction::Leave);
        stage(&mut party, b, a, PartyAction::Leave);
        let result = batches(&mut party, seats, [4, 5]);
        assert_eq!(result.each_ref().map(Vec::len), [4, 5]);
        assert_eq!(result[1][0], event_bytes(1, 9, 9));
        assert_eq!(party.phase, Phase::Neutral);
        assert!(party.pending.is_empty());
    }

    #[test]
    fn exact_unlink_discards_intents_and_only_an_allied_survivor_needs_reset() {
        let a = member(1, 11, 20);
        let b = member(2, 12, 30);
        let replacement = member(2, 13, 30);
        let mut party = Party::default();

        stage(&mut party, a, b, PartyAction::Invite);
        batches(&mut party, [a, b], [2; 2]);
        stage(&mut party, b, a, PartyAction::Accept);
        assert!(
            batches(&mut party, [a, b], [0; 2])
                .iter()
                .all(Vec::is_empty)
        );
        assert_eq!(party.unlink(replacement.peer), None);
        assert_eq!(party.pending.len(), 1);
        assert_eq!(party.unlink(b.peer), None);
        assert!(party.pending.is_empty());
        assert_eq!(party.phase, Phase::Neutral);
        assert!(
            batches(&mut party, [a, replacement], [20; 2])
                .iter()
                .all(Vec::is_empty)
        );

        stage(&mut party, a, replacement, PartyAction::Invite);
        batches(&mut party, [a, replacement], [2; 2]);
        stage(&mut party, replacement, a, PartyAction::Accept);
        assert_eq!(
            batches(&mut party, [a, replacement], [8, 9])
                .each_ref()
                .map(Vec::len),
            [8, 9],
        );

        stage(&mut party, a, replacement, PartyAction::Leave);
        assert_eq!(party.unlink(b.peer), None);
        assert_eq!(party.pending.len(), 1);
        assert_eq!(party.unlink(replacement.peer), Some(a.peer));
        assert_eq!(party.unlink(replacement.peer), None);
        assert_eq!(party.phase, Phase::Neutral);
        assert!(party.pending.is_empty());
    }

    fn stage_relation(
        party: &mut Party,
        from: Member,
        other: Member,
        kind: RelationKind,
        on: bool,
    ) {
        party.stage_relation(
            from,
            other,
            &c2s::SquelchHostile {
                relation: kind.code(),
                toggle: u8::from(on),
                player_id: other.unit_id.get(),
            },
        );
    }

    fn relation_bytes(from: u8, to: u8, mask: u8) -> Vec<u8> {
        bytes(0x8c, from, &[to, 0, 0, 0, mask, 0])
    }

    fn party_info_bytes(subject: u8, party_id: u16, level: u8, mask: u8, state: u8) -> Vec<u8> {
        let [lo, hi] = party_id.to_le_bytes();
        bytes(0x75, subject, &[lo, hi, level, 0, mask, 0, state, 0])
    }

    #[test]
    fn directed_relation_replies_use_current_party_and_preserve_flags_on_exit() {
        let a = member(1, 11, 99);
        let b = member(2, 12, 30);
        let seats = [a, b];
        let room = [20; 2];
        let mut party = Party::default();

        // Both normal changes and repeated enables broadcast; an already-clear
        // disable still refreshes the recipient-relative roster facts.
        for (on, advertised) in [(true, true), (true, true), (false, true), (false, false)] {
            stage_relation(&mut party, a, b, RelationKind::Squelch, on);
            let mask = if on { 4 } else { 0 };
            let mut expected = [Vec::new(), Vec::new()];
            if advertised {
                expected[0].push(relation_bytes(1, 2, mask));
                expected[1].push(relation_bytes(1, 2, mask));
            }
            expected[0].push(party_info_bytes(2, NO_PARTY, 30, mask, 0));
            expected[1].push(party_info_bytes(1, NO_PARTY, 99, 0, 0));
            assert_eq!(batches(&mut party, seats, room), expected);
        }

        // Separate client pending gates allow these two families in the same FIFO.
        stage(&mut party, a, b, PartyAction::Invite);
        stage_relation(&mut party, a, b, RelationKind::Ignore, true);
        let invite = batches(&mut party, seats, room);
        assert_eq!(
            invite,
            [
                vec![
                    bytes(0x8b, 2, &[4]),
                    relation_bytes(1, 2, 2),
                    party_info_bytes(2, NO_PARTY, 30, 2, 4),
                ],
                vec![
                    event_bytes(1, 5, 2),
                    bytes(0x8b, 1, &[2]),
                    relation_bytes(1, 2, 2),
                    party_info_bytes(1, NO_PARTY, 99, 0, 2),
                ],
            ],
        );

        stage_relation(&mut party, b, a, RelationKind::Squelch, true);
        stage(&mut party, b, a, PartyAction::Accept);
        let accept = batches(&mut party, seats, room);
        assert_eq!(accept.each_ref().map(Vec::len), [10, 11]);
        for group in &accept {
            assert_eq!(group[0], relation_bytes(2, 1, 4));
            assert_eq!(
                &group[4..6],
                &[relation_bytes(2, 1, 4), relation_bytes(1, 2, 2)]
            );
        }

        stage_relation(&mut party, a, b, RelationKind::Squelch, true);
        assert_eq!(
            batches(&mut party, seats, room),
            [
                vec![relation_bytes(1, 2, 6), party_info_bytes(2, 3, 30, 6, 1)],
                vec![relation_bytes(1, 2, 6), party_info_bytes(1, 3, 99, 4, 1)],
            ],
        );
        stage(&mut party, b, a, PartyAction::Leave);
        assert_eq!(
            batches(&mut party, seats, room),
            [
                vec![
                    event_bytes(2, 9, 9),
                    party_info_bytes(2, NO_PARTY, 30, 6, 0),
                    party_info_bytes(1, NO_PARTY, 99, 0, 1),
                    party_info_bytes(2, NO_PARTY, 30, 6, 0),
                    bytes(0x8d, 1, &[0xff, 0xff]),
                ],
                vec![
                    party_info_bytes(1, 3, 99, 4, 1),
                    party_info_bytes(2, NO_PARTY, 30, 0, 1),
                    bytes(0x8d, 2, &[0xff, 0xff]),
                    party_info_bytes(1, NO_PARTY, 99, 4, 0),
                ],
            ],
        );

        stage_relation(&mut party, a, b, RelationKind::Ignore, false);
        assert_eq!(
            batches(&mut party, seats, room),
            [
                vec![
                    relation_bytes(1, 2, 4),
                    party_info_bytes(2, NO_PARTY, 30, 4, 0)
                ],
                vec![
                    relation_bytes(1, 2, 4),
                    party_info_bytes(1, NO_PARTY, 99, 4, 0)
                ],
            ],
        );
    }

    #[test]
    fn authored_hostility_queues_both_edges_atomically_and_can_clear_after_joining() {
        let a = member(1, 11, 20);
        let b = member(2, 12, 30);
        let seats = [a, b];
        let handles = seats.map(Member::handle);
        let mut party = Party::default();
        stage_relation(&mut party, a, b, RelationKind::Ignore, true);
        stage_relation(&mut party, b, a, RelationKind::Squelch, true);
        batches(&mut party, seats, [4, 4]);
        assert_eq!(party.directed_flags(handles), [2, 4]);

        stage_relation(&mut party, a, b, RelationKind::Hostile, true);
        let (replies, committed) = party.reconcile(seats.map(Some), [true, false], [2, 3]);
        assert!(replies.is_empty());
        assert!(!committed);
        let (replies, committed) = party.reconcile(seats.map(Some), [true; 2], [2; 2]);
        assert!(replies.is_empty());
        assert!(!committed);
        assert_eq!(party.directed_flags(handles), [2, 4]);
        let enable = [
            vec![relation_bytes(1, 2, 10), relation_bytes(2, 1, 12)],
            vec![
                relation_bytes(1, 2, 10),
                relation_bytes(2, 1, 12),
                event_bytes(1, 3, 8),
            ],
        ];
        assert_eq!(batches(&mut party, seats, [2, 3]), enable);
        assert_eq!(party.directed_flags(handles), [10, 12]);

        stage_relation(&mut party, a, b, RelationKind::Hostile, true);
        let (replies, committed) = party.reconcile(seats.map(Some), [true; 2], [0; 2]);
        assert!(replies.is_empty());
        assert!(!committed);
        assert!(party.pending.is_empty());

        let clear = [
            vec![relation_bytes(1, 2, 2)],
            vec![relation_bytes(1, 2, 2), event_bytes(1, 4, 0)],
        ];
        stage_relation(&mut party, a, b, RelationKind::Hostile, false);
        assert_eq!(batches(&mut party, seats, [1, 2]), clear);
        assert_eq!(party.directed_flags(handles), [2, 12]);
        stage_relation(&mut party, a, b, RelationKind::Hostile, true);
        assert_eq!(batches(&mut party, seats, [2, 3]), enable);

        stage(&mut party, a, b, PartyAction::Invite);
        assert_eq!(
            batches(&mut party, seats, [1, 2]),
            [
                vec![bytes(0x8b, 2, &[4])],
                vec![event_bytes(1, 5, 2), bytes(0x8b, 1, &[2])],
            ]
        );
        stage(&mut party, b, a, PartyAction::Accept);
        let accepted = batches(&mut party, seats, [16; 2]);
        assert_eq!(accepted[0][0], bytes(0x8d, 1, &[3, 0]));
        assert!(matches!(party.phase, Phase::Allied { .. }));
        stage_relation(&mut party, a, b, RelationKind::Hostile, false);
        assert_eq!(batches(&mut party, seats, [1, 2]), clear);
        assert_eq!(party.directed_flags(handles), [2, 12]);

        stage_relation(&mut party, a, b, RelationKind::Hostile, true);
        assert!(party.pending.is_empty());
        stage_relation(&mut party, b, a, RelationKind::Hostile, false);
        let replacement = member(2, 13, 30);
        let (replies, committed) = party.reconcile([Some(a), Some(replacement)], [true; 2], [2; 2]);
        assert!(replies.is_empty());
        assert!(!committed);
        assert!(party.pending.is_empty());
        assert_eq!(party.directed_flags(handles), [2, 12]);
        assert_eq!(party.unlink(b.peer), Some(a.peer));
        assert_eq!(
            party.directed_flags([a.handle(), replacement.handle()]),
            [0; 2]
        );
    }

    #[test]
    fn overhead_blockers_preview_exact_disables_and_commit_only_with_both_reply_groups() {
        let a = member(1, 11, 20);
        let b = member(2, 12, 30);
        let replacement = member(2, 13, 30);
        let seats = [a, b];
        let mut party = Party::default();
        for (relation, toggle, player_id) in [
            (1, 1, 2),
            (5, 1, 2),
            (3, 2, 2),
            (2, 1, 1),
            (2, 1, 3),
            (4, 2, 2),
            (4, 1, 1),
            (4, 1, 3),
        ] {
            party.stage_relation(
                a,
                b,
                &c2s::SquelchHostile {
                    relation,
                    toggle,
                    player_id,
                },
            );
        }
        assert!(party.pending.is_empty());

        stage_relation(&mut party, a, b, RelationKind::Squelch, true);
        stage_relation(&mut party, b, a, RelationKind::Ignore, true);
        let (replies, committed) = party.reconcile(seats.map(Some), [true; 2], [1, 2]);
        assert!(replies.is_empty());
        assert!(!committed);
        assert!(!party.foreign_overhead_blocked(a, b, false));
        assert!(!party.foreign_overhead_blocked(a, b, true));
        assert_eq!(
            batches(&mut party, seats, [4, 4]).each_ref().map(Vec::len),
            [4, 4]
        );
        assert!(party.foreign_overhead_blocked(a, b, false));
        assert!(!party.foreign_overhead_blocked(b, a, false));

        stage_relation(&mut party, a, b, RelationKind::Squelch, false);
        stage_relation(&mut party, b, a, RelationKind::Squelch, false);
        // B's pending disable is on the wrong relation bit.
        assert!(party.foreign_overhead_blocked(a, b, true));
        batches(&mut party, seats, [3, 3]);
        assert!(party.foreign_overhead_blocked(a, b, false));

        stage_relation(&mut party, b, a, RelationKind::Ignore, false);
        assert!(!party.foreign_overhead_blocked(a, b, true));
        assert!(party.foreign_overhead_blocked(a, b, false));
        assert!(batches(&mut party, seats, [2, 1]).iter().all(Vec::is_empty));
        assert!(party.foreign_overhead_blocked(a, b, false));
        let (replies, committed) = party.reconcile(seats.map(Some), [true; 2], [2, 2]);
        assert_eq!(replies.len(), 4);
        assert!(committed);
        assert!(!party.foreign_overhead_blocked(a, b, false));

        stage_relation(&mut party, b, a, RelationKind::Ignore, false);
        let (replies, committed) = party.reconcile(seats.map(Some), [true; 2], [1; 2]);
        assert_eq!(replies.len(), 2);
        assert!(replies.iter().all(|reply| reply.message.opcode() == 0x75));
        assert!(committed);

        stage_relation(&mut party, b, a, RelationKind::Ignore, true);
        batches(&mut party, seats, [2, 2]);
        stage_relation(&mut party, b, a, RelationKind::Ignore, false);
        assert_eq!(party.unlink(replacement.peer), None);
        assert!(party.foreign_overhead_blocked(a, b, false));
        assert!(!party.foreign_overhead_blocked(a, replacement, false));
        assert_eq!(party.unlink(b.peer), None);
        assert!(!party.foreign_overhead_blocked(a, b, false));
        assert!(
            batches(&mut party, [a, replacement], [4, 4])
                .iter()
                .all(Vec::is_empty)
        );
        assert!(party.pending.is_empty());

        stage(&mut party, a, replacement, PartyAction::Invite);
        stage_relation(&mut party, a, replacement, RelationKind::Squelch, true);
        let (replies, committed) = party.reconcile([Some(a), Some(replacement)], [true; 2], [1, 2]);
        assert_eq!(replies.len(), 3); // The earlier Invite fits by itself.
        assert!(!committed);
        assert_eq!(party.pending.len(), 1);
    }
}
