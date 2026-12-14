use std::num::NonZeroU32;

use d2_gs::{d2gs::Position, d2gs_messages::{ServerMessage, s2c}, movement::{ServerMotion, UnitUpdate}, skill_casts::CastPacket};

use super::{
    PLAYER_UNIT_TYPE, RoomIdentity,
    overhead::OverheadView,
    party::Party,
    room_egress::{RoomEdge, RoomReply},
};
use crate::multi_peer::{Peer, PeerReply};

#[derive(Clone, Copy)]
pub(super) struct PeerSnapshot<'a> {
    pub(super) peer: Peer,
    pub(super) unit_id: NonZeroU32,
    pub(super) name: &'a [u8],
    pub(super) class_id: u8,
    pub(super) roster_level: Option<u16>,
    pub(super) position: Position,
}

impl PeerSnapshot<'_> {
    pub(super) fn assignment_messages(
        self,
        recipient: PeerSnapshot<'_>,
        party: &Party,
    ) -> Vec<ServerMessage> {
        let unit_id = self.unit_id.get();
        let mut messages = vec![ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id,
            class_id: self.class_id,
            name: self.name.to_vec(),
            x: self.position.x,
            y: self.position.y,
        })];
        messages.extend(party.assignment_info(recipient, self));
        if let Some(level) = self.roster_level {
            messages.push(ServerMessage::UnitStat(s2c::UnitStat {
                unit_id,
                stat: super::stat_cost_bin::ROSTER_LEVEL_STAT as u8,
                value: i32::from(level),
            }));
        }
        messages
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct ReadyResident {
    peer: Peer,
    unit_id: NonZeroU32,
    room: RoomIdentity,
    position: Position,
}

#[derive(Clone, Copy)]
struct Advertisement {
    recipient: Peer,
    subject: Peer,
    unit_id: NonZeroU32,
    position: Position,
    overhead: OverheadState,
}

#[derive(Clone, Copy)]
struct OwnOverhead {
    recipient: Peer,
    unit_id: NonZeroU32,
    state: OverheadState,
}

impl OwnOverhead {
    fn belongs_to(&self, recipient: PeerSnapshot<'_>) -> bool {
        self.recipient == recipient.peer && self.unit_id == recipient.unit_id
    }
}

#[derive(Clone, Copy, Default)]
struct OverheadState {
    shown: Option<u32>,
    suppressed: Option<u32>,
}

#[derive(Clone, Copy)]
enum OverheadChange<'a> {
    None,
    Suppress(u32),
    Show(OverheadView<'a>),
    Clear,
}

#[derive(Clone, Copy)]
struct OverheadPlan<'a> {
    unit_id: NonZeroU32,
    live_revision: Option<u32>,
    change: OverheadChange<'a>,
}

impl<'a> OverheadPlan<'a> {
    fn new(
        unit_id: NonZeroU32,
        state: OverheadState,
        live: Option<OverheadView<'a>>,
        blocked: bool,
    ) -> Self {
        let live_revision = live.map(|view| view.revision);
        let change = match live {
            Some(view) if state.shown != live_revision && state.suppressed != live_revision => {
                if blocked {
                    OverheadChange::Suppress(view.revision)
                } else {
                    OverheadChange::Show(view)
                }
            }
            None if state.shown.is_some() => OverheadChange::Clear,
            _ => OverheadChange::None,
        };
        Self {
            unit_id,
            live_revision,
            change,
        }
    }

    fn apply(self, state: &mut OverheadState, can_send: bool) -> Option<ServerMessage> {
        state.suppressed = state
            .suppressed
            .filter(|&revision| self.live_revision == Some(revision));
        let unit_id = self.unit_id.get();
        match self.change {
            OverheadChange::Suppress(revision) => {
                // Remember this suppressed revision independently of the text already on screen.
                state.suppressed = Some(revision);
                None
            }
            OverheadChange::Show(view) if can_send => {
                state.shown = Some(view.revision);
                Some(ServerMessage::Chat(s2c::Chat {
                    chat_type: 5,
                    language: view.language,
                    unit_type: PLAYER_UNIT_TYPE,
                    unit_id,
                    message: view.text.to_vec(),
                    ..s2c::Chat::default()
                }))
            }
            OverheadChange::Clear if can_send => {
                state.shown = None;
                Some(ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
                    unit_type: PLAYER_UNIT_TYPE,
                    unit_id,
                }))
            }
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct PeerVisibility {
    advertised: [Option<Advertisement>; 2],
    /// Inits a recipient's load already carried, kept until that recipient is ready.
    loaded: [Option<Advertisement>; 2],
    own_overhead: [Option<OwnOverhead>; 2],
    residents: [Option<ReadyResident>; 2],
}

impl PeerVisibility {
    /// Return the previous publications for each live generation and retain
    /// the visibility the adjoining-room client passes will commit this frame.
    pub(super) fn walk_room_publications(
        &mut self,
        viewers: [Option<PeerSnapshot<'_>>; 2],
        subjects: [Option<PeerSnapshot<'_>>; 2],
        in_view: bool,
    ) -> [Option<(Peer, NonZeroU32)>; 2] {
        std::array::from_fn(|i| {
            let viewer = viewers[i].map(|slot| slot.peer);
            let old = self.take_advertised(i, viewer);
            let viewer = viewers[i]?;
            if let Some(other) = subjects[1 - i].filter(|o| {
                in_view
                    && o.peer.connection != viewer.peer.connection
                    && o.unit_id != viewer.unit_id
            }) {
                self.advertised[i] = Some(Advertisement {
                    recipient: viewer.peer,
                    subject: other.peer,
                    unit_id: other.unit_id,
                    position: other.position,
                    overhead: old
                        .filter(|o| o.subject == other.peer && o.unit_id == other.unit_id)
                        .map(|o| o.overhead)
                        .unwrap_or_default(),
                });
            }
            old.map(|o| (o.subject, o.unit_id))
        })
    }

    /// This seat's advertisement to `recipient`, or the one its load carried. A seat without
    /// a ready recipient keeps its load's advertisement for the recipient's first ready frame.
    fn take_advertised(&mut self, seat: usize, recipient: Option<Peer>) -> Option<Advertisement> {
        let old = self.advertised[seat].take();
        let recipient = recipient?;
        old.filter(|old| old.recipient == recipient).or_else(|| {
            self.loaded[seat]
                .take()
                .filter(|loaded| loaded.recipient == recipient)
        })
    }

    /// The load already revealed `subject`. Preserve that visibility on the recipient's first
    /// ready frame.
    pub(super) fn mark_advertised(&mut self, seat: usize, recipient: Peer, subject: PeerSnapshot<'_>) {
        self.loaded[seat] = Some(Advertisement {
            recipient,
            subject: subject.peer,
            unit_id: subject.unit_id,
            position: subject.position,
            overhead: OverheadState::default(),
        });
    }

    pub(super) fn mutually_advertised(&self, slots: [Option<PeerSnapshot<'_>>; 2]) -> bool {
        let [Some(primary), Some(sibling)] = slots else {
            return false;
        };
        [(primary, sibling), (sibling, primary)]
            .into_iter()
            .zip(self.advertised)
            .all(|((recipient, subject), old)| {
                old.is_some_and(|old| {
                    old.recipient == recipient.peer
                        && old.subject == subject.peer
                        && old.unit_id == subject.unit_id
                })
            })
    }

    /// The caller supplies live peers whose LoadComplete writes have finished, in
    /// fixed seat order, and checks whether their committed rooms are in each other's neighborhood.
    /// Keep a live recipient in `slots` when its sibling loses visibility so it
    /// receives the removal. `rooms` contains the same owners' committed rooms.
    /// The room projector handles only edges matching the recipient's room delta.
    /// A failed enqueue must retire that connection before the next reconciliation.
    #[cfg(test)]
    pub(super) fn reconcile_room_edges(
        &mut self,
        party: &Party,
        slots: [Option<PeerSnapshot<'_>>; 2],
        in_view: bool,
        rooms: [Option<RoomIdentity>; 2],
        known_walk_targets: [Option<NonZeroU32>; 2],
    ) -> Vec<RoomReply> {
        self.reconcile_walk_room_edges(party, slots, in_view, rooms, known_walk_targets, [None; 2], &|_, _| true)
    }

    /// As `reconcile_room_edges`, with walk observations. Use `previously_seen(viewer_room, room)`
    /// to send retained subjects' movement in the old neighborhood before the viewer changes
    /// rooms. Subjects visible only in the new neighborhood receive an initialization packet
    /// during room reveal.
    #[cfg(test)]
    pub(super) fn reconcile_walk_room_edges(
        &mut self,
        party: &Party,
        slots: [Option<PeerSnapshot<'_>>; 2],
        in_view: bool,
        rooms: [Option<RoomIdentity>; 2],
        known_walk_targets: [Option<NonZeroU32>; 2],
        observations: [Option<super::ordinary_walk::WalkObservation>; 2],
        previously_seen: &dyn Fn(RoomIdentity, RoomIdentity) -> bool,
    ) -> Vec<RoomReply> {
        self.reconcile_subject_room_edges(
            party,
            slots,
            [true; 2],
            in_view,
            rooms,
            known_walk_targets,
            observations,
            previously_seen,
        )
    }

    /// As `reconcile_walk_room_edges`, where only the seats marked in `recipients` view.
    /// A subject-only seat (a placed entrant whose session is not ready yet) is initialized
    /// to the ready recipients and keeps its load's advertisement for its first ready frame.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reconcile_subject_room_edges(
        &mut self,
        party: &Party,
        slots: [Option<PeerSnapshot<'_>>; 2],
        recipients: [bool; 2],
        in_view: bool,
        rooms: [Option<RoomIdentity>; 2],
        known_walk_targets: [Option<NonZeroU32>; 2],
        observations: [Option<super::ordinary_walk::WalkObservation>; 2],
        previously_seen: &dyn Fn(RoomIdentity, RoomIdentity) -> bool,
    ) -> Vec<RoomReply> {
        let current = std::array::from_fn(|seat| {
            let slot = slots[seat]?;
            Some(ReadyResident {
                peer: slot.peer,
                unit_id: slot.unit_id,
                room: rooms[seat]?,
                position: slot.position,
            })
        });
        let previous = std::mem::replace(&mut self.residents, current);
        let mut replies = Vec::new();
        for (seat, slot) in slots.into_iter().enumerate() {
            if !recipients[seat] {
                continue;
            }
            let old = self.take_advertised(seat, slot.map(|slot| slot.peer));
            let Some(recipient) = slot else { continue };
            let other = 1 - seat;
            let subject = slots[other].filter(|subject| {
                in_view
                    && subject.peer.connection != recipient.peer.connection
                    && subject.unit_id != recipient.unit_id
            });
            // The viewer may move, but its connection and unit must span both snapshots.
            let continued_viewer = previous[seat].is_some_and(|viewer| {
                viewer.peer == recipient.peer && viewer.unit_id == recipient.unit_id
            });
            let viewer_crossed = previous[seat]
                .zip(current[seat])
                .is_some_and(|(before, after)| before.room != after.room);
            let entry_resident = current[other].filter(|&resident| {
                continued_viewer
                    && previous[other].is_some_and(|before| {
                        before.peer == resident.peer
                            && before.unit_id == resident.unit_id
                            && (before == resident || viewer_crossed)
                    })
            });
            let retained = old.filter(|old| {
                subject.is_some_and(|subject| {
                    old.subject == subject.peer && old.unit_id == subject.unit_id
                })
            });
            // The moved subject's room relative to the viewer's previous neighbourhood.
            let dispatched_before_change = match (previous[seat], rooms[other]) {
                (Some(viewer), Some(room)) if continued_viewer => previously_seen(viewer.room, room),
                _ => true,
            };
            let reinit = viewer_crossed && !dispatched_before_change;
            let mut queue = |message, edge, previous_room_update| {
                replies.push(RoomReply {
                    reply: PeerReply {
                        to: recipient.peer.connection,
                        message,
                    },
                    edge,
                    previous_room_update,
                });
            };
            if let Some(old) = old.filter(|_| retained.is_none()) {
                // A continuing subject may have moved away from its last
                // published room. The room writer matches this candidate to
                // an actual hide for the exact published room.
                let edge = previous[other].and_then(|resident| {
                    let present = current[other]?;
                    (continued_viewer
                        && resident.peer == old.subject
                        && resident.unit_id == old.unit_id
                        && resident.position == old.position
                        && present.peer == resident.peer
                        && present.unit_id == resident.unit_id
                        && (present == resident || viewer_crossed))
                        .then_some(RoomEdge::Exit(resident.room))
                });
                queue(
                    ServerMessage::RemoveUnit(s2c::RemoveUnit {
                        unit_type: PLAYER_UNIT_TYPE,
                        unit_id: old.unit_id.get(),
                    }),
                    edge,
                    false,
                );
            }
            if let Some(subject) = subject {
                let unit_id = subject.unit_id.get();
                match retained {
                    None => {
                        let edge = entry_resident
                            .filter(|_| old.is_none())
                            .map(|resident| RoomEdge::Enter(resident.room));
                        for message in subject.assignment_messages(recipient, party) {
                            queue(message, edge, false);
                        }
                    }
                    Some(_) if observations[other].is_some() => {
                        // This qualified world has one installed room in the old client's neighborhood.
                        if continued_viewer
                            && previous[seat]
                                .is_some_and(|viewer| Some(viewer.room) == rooms[other])
                            && let Some(message) = observations[other]
                                .and_then(|mode| mode.message(unit_id, subject.position))
                        {
                            queue(message, None, false);
                        }
                    }
                    Some(old) if old.position == subject.position => {}
                    Some(_) if !reinit => {
                        if let Some(target) = known_walk_targets[seat] {
                            queue(
                                ServerMessage::Cast(CastPacket::ToTarget {
                                    unit_type: PLAYER_UNIT_TYPE,
                                    unit_id,
                                    flags: 0,
                                    target_type: super::UNIT_MONSTER,
                                    target_id: target.get(),
                                    x: subject.position.x,
                                    y: subject.position.y,
                                }),
                                None,
                                true,
                            );
                        }
                        queue(
                            ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                                unit_type: PLAYER_UNIT_TYPE,
                                unit_id,
                                position: subject.position,
                            }])),
                            None,
                            true,
                        );
                    }
                    Some(_) => {
                        // Initialize a peer first visible from the viewer's new rooms during room
                        // reveal.
                        let edge = rooms[other].map(RoomEdge::Enter);
                        for message in subject.assignment_messages(recipient, party) {
                            queue(message, edge, false);
                        }
                    }
                }
                self.advertised[seat] = Some(Advertisement {
                    recipient: recipient.peer,
                    subject: subject.peer,
                    unit_id: subject.unit_id,
                    position: subject.position,
                    overhead: retained.map(|old| old.overhead).unwrap_or_default(),
                });
            }
        }
        replies
    }

    #[cfg(test)]
    fn reconcile(&mut self, slots: [Option<PeerSnapshot<'_>>; 2], in_view: bool) -> Vec<PeerReply> {
        self.reconcile_room_edges(&Party::default(), slots, in_view, [None; 2], [None; 2])
            .into_iter()
            .map(|reply| reply.reply)
            .collect()
    }

    fn overhead_plans<'a>(
        &self,
        seat: usize,
        slots: [Option<PeerSnapshot<'_>>; 2],
        views: [Option<OverheadView<'a>>; 2],
        blocked: bool,
    ) -> [Option<OverheadPlan<'a>>; 2] {
        let Some(recipient) = slots[seat] else {
            return [None; 2];
        };
        let own = self.own_overhead[seat]
            .filter(|old| old.belongs_to(recipient))
            .map(|old| old.state)
            .unwrap_or_default();
        let other = 1 - seat;
        let foreign = self.advertised[seat]
            .zip(slots[other])
            .filter(|(old, subject)| {
                old.recipient == recipient.peer
                    && old.subject == subject.peer
                    && old.unit_id == subject.unit_id
            })
            .map(|(old, _)| OverheadPlan::new(old.unit_id, old.overhead, views[other], blocked));
        [
            Some(OverheadPlan::new(
                recipient.unit_id,
                own,
                views[seat],
                false,
            )),
            foreign,
        ]
    }

    /// Count records that could be emitted with the supplied recipient gates.
    pub(super) fn overhead_demand(
        &self,
        slots: [Option<PeerSnapshot<'_>>; 2],
        views: [Option<OverheadView<'_>>; 2],
        blocked: [bool; 2],
    ) -> [usize; 2] {
        std::array::from_fn(|seat| {
            self.overhead_plans(seat, slots, views, blocked[seat])
                .into_iter()
                .flatten()
                .filter(|plan| {
                    matches!(plan.change, OverheadChange::Show(_) | OverheadChange::Clear)
                })
                .count()
        })
    }

    /// Append overhead after reconciling these same slots and budgeting the existing
    /// replies. The FIFO either accepts the batch or retires its exact recipient.
    pub(super) fn reconcile_overhead(
        &mut self,
        slots: [Option<PeerSnapshot<'_>>; 2],
        views: [Option<OverheadView<'_>>; 2],
        remaining: [usize; 2],
        blocked: [bool; 2],
    ) -> Vec<PeerReply> {
        let mut replies = Vec::new();
        for (seat, slot) in slots.into_iter().enumerate() {
            let plans = self.overhead_plans(seat, slots, views, blocked[seat]);
            let previous = self.own_overhead[seat].take();
            let Some(recipient) = slot else { continue };
            let mut own = previous
                .filter(|old| old.belongs_to(recipient))
                .unwrap_or(OwnOverhead {
                    recipient: recipient.peer,
                    unit_id: recipient.unit_id,
                    state: OverheadState::default(),
                });
            // Clear text already on screen before showing new text. Equal priorities
            // retain the owner before the sibling.
            let clears = plans
                .map(|plan| plan.is_some_and(|plan| matches!(plan.change, OverheadChange::Clear)));
            let order = if clears == [false, true] {
                [1, 0]
            } else {
                [0, 1]
            };
            let mut available = remaining[seat];
            for source in order {
                let Some(plan) = plans[source] else { continue };
                let state = if source == 0 {
                    &mut own.state
                } else {
                    &mut self.advertised[seat]
                        .as_mut()
                        .expect("planned foreign overhead has an advertisement")
                        .overhead
                };
                if let Some(message) = plan.apply(state, available > 0) {
                    replies.push(PeerReply {
                        to: recipient.peer.connection,
                        message,
                    });
                    available -= 1;
                }
            }
            self.own_overhead[seat] = own.state.shown.is_some().then_some(own);
        }
        replies
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    fn snapshot(seat: u16, connection: u64, x: u16) -> PeerSnapshot<'static> {
        PeerSnapshot {
            peer: Peer {
                identity: PeerIdentity(seat),
                connection: ConnectionId(connection),
            },
            unit_id: NonZeroU32::new(u32::from(seat)).unwrap(),
            roster_level: None,
            name: if seat == 1 { b"First" } else { b"Second" },
            class_id: seat as u8,
            position: Position { x, y: 118 },
        }
    }

    fn addressed(replies: Vec<PeerReply>) -> Vec<(ConnectionId, ServerMessage)> {
        replies
            .into_iter()
            .map(|reply| (reply.to, reply.message))
            .collect()
    }

    fn assigned(unit_id: u32, class_id: u8, name: &[u8], x: u16) -> ServerMessage {
        ServerMessage::CreatePlayer(s2c::CreatePlayer {
            unit_id,
            class_id,
            name: name.to_vec(),
            x,
            y: 118,
        })
    }

    fn removed(unit_id: u32) -> ServerMessage {
        ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: 0,
            unit_id,
        })
    }

    fn display(unit_id: u32, view: OverheadView<'_>) -> ServerMessage {
        ServerMessage::Chat(s2c::Chat {
            chat_type: 5,
            language: view.language,
            unit_type: 0,
            unit_id,
            message: view.text.to_vec(),
            ..Default::default()
        })
    }

    fn clear(unit_id: u32) -> ServerMessage {
        ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
            unit_type: 0,
            unit_id,
        })
    }

    #[test]
    fn only_stationary_ready_residents_follow_room_edges() {
        let mut visibility = PeerVisibility::default();
        let first = snapshot(1, 21, 86);
        let second = snapshot(2, 22, 100);
        let [away, nearby, resident, other] = [8, 9, 10, 11].map(|x| RoomIdentity {
            area: 1,
            tile: [x, 11],
        });
        let a = ConnectionId(21);
        let b = ConnectionId(22);
        let tagged = |replies: Vec<RoomReply>| {
            replies
                .into_iter()
                .map(|record| (record.reply.to, record.reply.message, record.edge))
                .collect::<Vec<_>>()
        };

        let hidden = [Some(first), Some(second)];
        assert!(
            visibility
                .reconcile_room_edges(
                    &Party::default(),
                    hidden,
                    false,
                    [Some(away), Some(resident)],
                    [None; 2]
                )
                .is_empty()
        );
        let mut closer = first;
        closer.position.x = 94;
        let visible = [Some(closer), Some(second)];
        assert_eq!(
            tagged(visibility.reconcile_room_edges(
                &Party::default(),
                visible,
                true,
                [Some(nearby), Some(resident)],
                [None; 2]
            )),
            [
                (
                    a,
                    assigned(2, 2, b"Second", 100),
                    Some(RoomEdge::Enter(resident))
                ),
                (b, assigned(1, 1, b"First", 94), None),
            ],
        );
        let live = OverheadView {
            text: b"Resident",
            language: 0,
            revision: 1,
        };
        assert_eq!(
            addressed(visibility.reconcile_overhead(
                visible,
                [None, Some(live)],
                [1, 0],
                [false; 2]
            )),
            [(a, display(2, live))],
        );

        assert_eq!(
            tagged(visibility.reconcile_room_edges(
                &Party::default(),
                hidden,
                false,
                [Some(away), Some(resident)],
                [None; 2]
            )),
            [
                (a, removed(2), Some(RoomEdge::Exit(resident))),
                (b, removed(1), None),
            ],
        );
        assert_eq!(
            visibility.overhead_demand(hidden, [None; 2], [false; 2]),
            [0, 0]
        );
        assert!(
            visibility
                .reconcile_overhead(hidden, [None; 2], [2, 2], [false; 2])
                .is_empty()
        );

        // A room change prevents a tag even if the subject's world position stays the same.
        assert_eq!(
            tagged(visibility.reconcile_room_edges(
                &Party::default(),
                hidden,
                true,
                [Some(away), Some(other)],
                [None; 2]
            )),
            [
                (a, assigned(2, 2, b"Second", 100), None),
                (b, assigned(1, 1, b"First", 86), Some(RoomEdge::Enter(away))),
            ],
        );
        let mut stepped = second;
        stepped.position.x = 101;
        let moving = [Some(first), Some(stepped)];
        assert_eq!(
            tagged(visibility.reconcile_room_edges(
                &Party::default(),
                moving,
                true,
                [Some(away), Some(other)],
                [None; 2]
            )),
            [(
                a,
                ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                    unit_type: PLAYER_UNIT_TYPE,
                    unit_id: 2,
                    position: stepped.position,
                }])),
                None,
            )],
        );

        let mut replacement = stepped;
        replacement.peer.connection = ConnectionId(23);
        let reused = [Some(first), Some(replacement)];
        assert_eq!(
            tagged(visibility.reconcile_room_edges(
                &Party::default(),
                reused,
                true,
                [Some(away), Some(other)],
                [None; 2]
            )),
            [
                (a, removed(2), None),
                (a, assigned(2, 2, b"Second", 101), None),
                (
                    replacement.peer.connection,
                    assigned(1, 1, b"First", 86),
                    None
                ),
            ],
        );
        assert_eq!(
            tagged(visibility.reconcile_room_edges(
                &Party::default(),
                [Some(first), None],
                false,
                [Some(away), None],
                [None; 2]
            )),
            [(a, removed(2), None)],
        );
    }

    #[test]
    fn moving_sibling_assignment_follows_its_committed_room_edge() {
        let [away, nearby, resident] = [18, 19, 20].map(|x| RoomIdentity {
            area: 1,
            tile: [x, 23],
        });
        let first = snapshot(1, 21, 94);
        let second = snapshot(2, 22, 102);

        for replacement in [None, Some(ConnectionId(23))] {
            let mut visibility = PeerVisibility::default();
            assert!(
                visibility
                    .reconcile_room_edges(
                        &Party::default(),
                        [Some(first), Some(second)],
                        false,
                        [Some(away), Some(resident)],
                        [None; 2],
                    )
                    .is_empty()
            );

            let mut viewer = first;
            viewer.position.x = 95;
            let mut mover = second;
            mover.position.x = 103;
            if let Some(connection) = replacement {
                mover.peer.connection = connection;
            }
            let ready = [Some(viewer), Some(mover)];
            let rooms = [Some(nearby), Some(resident)];
            let replies =
                visibility.reconcile_room_edges(&Party::default(), ready, true, rooms, [None; 2]);
            assert_eq!(
                replies
                    .into_iter()
                    .map(|record| (record.reply.to, record.reply.message, record.edge))
                    .collect::<Vec<_>>(),
                [
                    (
                        first.peer.connection,
                        assigned(2, 2, b"Second", 103),
                        replacement.is_none().then_some(RoomEdge::Enter(resident)),
                    ),
                    (mover.peer.connection, assigned(1, 1, b"First", 95), None),
                ],
            );
            assert!(
                visibility
                    .reconcile_room_edges(&Party::default(), ready, true, rooms, [None; 2])
                    .is_empty()
            );
        }
    }

    #[test]
    fn a_committed_step_reaches_only_the_observer() {
        let mut visibility = PeerVisibility::default();
        let first = snapshot(1, 21, 86);
        let mut second = snapshot(2, 22, 88);
        assert!(visibility.reconcile([Some(first), None], true).is_empty());

        assert_eq!(
            addressed(visibility.reconcile([Some(first), Some(second)], true)),
            [
                (ConnectionId(21), assigned(2, 2, b"Second", 88)),
                (ConnectionId(22), assigned(1, 1, b"First", 86)),
            ]
        );
        assert!(
            visibility
                .reconcile([Some(first), Some(second)], true)
                .is_empty()
        );

        second.position.x = 87;
        assert_eq!(
            addressed(visibility.reconcile([Some(first), Some(second)], true)),
            [(
                ConnectionId(21),
                ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                    unit_type: 0,
                    unit_id: 2,
                    position: Position { x: 87, y: 118 },
                }])),
            )]
        );
        assert!(
            visibility
                .reconcile([Some(first), Some(second)], true)
                .is_empty()
        );
        assert_eq!(
            addressed(visibility.reconcile([Some(first), None], true)),
            [(ConnectionId(21), removed(2))]
        );
        assert!(visibility.reconcile([Some(first), None], true).is_empty());
    }

    #[test]
    fn target_walk_precedes_position_only_for_the_retained_mover() {
        let mut visibility = PeerVisibility::default();
        let first = snapshot(1, 21, 86);
        let mut second = snapshot(2, 22, 88);
        let target = NonZeroU32::new(0x1122_3344);
        let authorized = [target, None];
        let records = |visibility: &mut PeerVisibility, second, authorized| {
            visibility
                .reconcile_room_edges(
                    &Party::default(),
                    [Some(first), Some(second)],
                    true,
                    [None; 2],
                    authorized,
                )
                .into_iter()
                .map(|record| (record.reply.to, record.reply.message.encode()))
                .collect::<Vec<_>>()
        };

        // A newly assigned mover never gets a target event, even with a known target.
        let initial = records(&mut visibility, second, authorized);
        assert_eq!(
            initial
                .iter()
                .map(|(_, bytes)| bytes[0])
                .collect::<Vec<_>>(),
            [0x59, 0x59]
        );

        second.position.x = 87;
        let walk = [
            0x10, 0, 2, 0, 0, 0, 0, 1, 0x44, 0x33, 0x22, 0x11, 87, 0, 118, 0,
        ];
        let position = [
            0x16, 22, 0, 1, 0, 2, 0, 0, 0, 87, 0, 118, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(
            records(&mut visibility, second, authorized),
            [
                (first.peer.connection, walk.to_vec()),
                (first.peer.connection, position.to_vec())
            ]
        );
        assert!(records(&mut visibility, second, authorized).is_empty());

        second.position.x = 86;
        let continuation = records(&mut visibility, second, [None; 2]);
        assert_eq!(continuation.len(), 1);
        assert_eq!(continuation[0].0, first.peer.connection);
        assert_eq!(continuation[0].1[0], 0x16);

        second.peer.connection = ConnectionId(23);
        let replacement = records(&mut visibility, second, authorized);
        assert_eq!(
            replacement
                .iter()
                .map(|(_, bytes)| bytes[0])
                .collect::<Vec<_>>(),
            [0x0a, 0x59, 0x59]
        );
    }

    #[test]
    fn replaces_a_reused_unit_in_order_and_skips_the_old_recipient() {
        let mut visibility = PeerVisibility::default();
        let mut first = snapshot(1, 21, 86);
        let second = snapshot(2, 22, 88);
        assert_eq!(
            visibility
                .reconcile([Some(first), Some(second)], true)
                .len(),
            2
        );

        first.position.x = 85;
        let replacement = snapshot(2, 23, 89);
        assert_eq!(
            addressed(visibility.reconcile([Some(first), Some(replacement)], true)),
            [
                (ConnectionId(21), removed(2)),
                (ConnectionId(21), assigned(2, 2, b"Second", 89)),
                (ConnectionId(23), assigned(1, 1, b"First", 85)),
            ]
        );
        assert!(visibility.reconcile([None, None], false).is_empty());
        assert_eq!(
            addressed(visibility.reconcile([Some(first), Some(replacement)], true)),
            [
                (ConnectionId(21), assigned(2, 2, b"Second", 89)),
                (ConnectionId(23), assigned(1, 1, b"First", 85)),
            ]
        );
    }

    #[test]
    fn moving_sibling_deletion_follows_the_last_published_room_edge() {
        use super::super::room_egress::{RoomDelta, RoomEgress};

        let room = |x| RoomIdentity {
            area: 1,
            tile: [x, 23],
        };
        let before = [snapshot(1, 21, 90), snapshot(2, 22, 99)];
        let prior_rooms = [room(18), room(19)];
        let after = [snapshot(1, 21, 89), snapshot(2, 22, 100)];
        let current_rooms = [room(17), room(20)];
        let mut visibility = PeerVisibility::default();
        assert_eq!(
            visibility
                .reconcile_room_edges(
                    &Party::default(),
                    before.map(Some),
                    true,
                    prior_rooms.map(Some),
                    [None; 2]
                )
                .len(),
            2
        );
        let records = visibility.reconcile_room_edges(
            &Party::default(),
            after.map(Some),
            false,
            current_rooms.map(Some),
            [None; 2],
        );
        assert_eq!(records.len(), 2);

        for (seat, record) in records.iter().enumerate() {
            let from = 1 - seat;
            assert_eq!(record.reply.to, after[seat].peer.connection);
            assert_eq!(
                record.reply.message.encode(),
                [0x0a, 0, (from + 1) as u8, 0, 0, 0]
            );
            assert_eq!(record.edge, Some(RoomEdge::Exit(prior_rooms[from])));

            for (hidden, opcodes) in [
                (prior_rooms[from], [0x07, 0x0a, 0x08]),
                (current_rooms[from], [0x07, 0x08, 0x0a]),
            ] {
                let mut out = RoomEgress::new(
                    after[seat].peer,
                    RoomDelta {
                        entered: vec![room(30)],
                        exited: vec![hidden],
                    },
                );
                out.push(record.edge, record.reply.message.clone());
                let mut batch = Vec::new();
                out.append_to(&mut batch);
                assert_eq!(
                    batch
                        .iter()
                        .map(|reply| reply.message.opcode())
                        .collect::<Vec<_>>(),
                    opcodes
                );
            }
        }
        assert!(
            visibility
                .reconcile_room_edges(
                    &Party::default(),
                    after.map(Some),
                    false,
                    current_rooms.map(Some),
                    [None; 2]
                )
                .is_empty()
        );
    }

    #[test]
    fn world_boundary_withdraws_both_advertisements_while_peers_stay_live() {
        let mut visibility = PeerVisibility::default();
        let first = snapshot(1, 21, 86);
        let mut second = snapshot(2, 22, 88);
        assert!(
            visibility
                .reconcile([Some(first), Some(second)], false)
                .is_empty()
        );
        assert_eq!(
            visibility
                .reconcile([Some(first), Some(second)], true)
                .len(),
            2
        );

        second.position.x = 89;
        assert_eq!(
            addressed(visibility.reconcile([Some(first), Some(second)], false)),
            [
                (ConnectionId(21), removed(2)),
                (ConnectionId(22), removed(1))
            ]
        );
        assert!(
            visibility
                .reconcile([Some(first), Some(second)], false)
                .is_empty()
        );
        assert_eq!(
            addressed(visibility.reconcile([Some(first), Some(second)], true)),
            [
                (ConnectionId(21), assigned(2, 2, b"Second", 89)),
                (ConnectionId(22), assigned(1, 1, b"First", 86)),
            ]
        );
    }

    #[test]
    fn own_connection_and_own_wire_unit_never_enter_visibility() {
        let mut visibility = PeerVisibility::default();
        let first = snapshot(1, 21, 86);
        let same_connection = snapshot(2, 21, 88);
        let same_unit = PeerSnapshot {
            unit_id: first.unit_id,
            ..snapshot(2, 22, 88)
        };

        for duplicate in [same_connection, same_unit] {
            assert!(
                visibility
                    .reconcile([Some(first), Some(duplicate)], true)
                    .is_empty()
            );
        }
    }

    #[test]
    fn overhead_budget_defers_delivery_and_removal_consumes_pending_clear() {
        let mut visibility = PeerVisibility::default();
        let slots = [Some(snapshot(1, 21, 86)), Some(snapshot(2, 22, 88))];
        let first = OverheadView {
            text: b"First text",
            language: 0,
            revision: 1,
        };
        let second = OverheadView {
            text: b"Second text",
            language: 7,
            revision: 2,
        };
        let updated = OverheadView {
            text: b"Replacement",
            revision: 3,
            ..first
        };
        let renewed = OverheadView {
            revision: 4,
            ..second
        };
        let both = [Some(first), Some(second)];
        let first_only = [Some(updated), None];
        let open = [false; 2];
        assert_eq!(visibility.reconcile(slots, true).len(), 2);

        assert!(
            visibility
                .reconcile_overhead(slots, both, [0, 0], open)
                .is_empty()
        );
        assert!(
            visibility
                .reconcile_overhead(slots, [None; 2], [2, 2], open)
                .is_empty()
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, both, [2, 0], open)),
            [
                (ConnectionId(21), display(1, first)),
                (ConnectionId(21), display(2, second))
            ]
        );

        assert!(
            visibility
                .reconcile_overhead(slots, first_only, [0, 0], open)
                .is_empty()
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, first_only, [1, 0], open)),
            [(ConnectionId(21), clear(2))]
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, first_only, [1, 0], open)),
            [(ConnectionId(21), display(1, updated))]
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(
                slots,
                [Some(updated), Some(renewed)],
                [1, 1],
                open
            )),
            [
                (ConnectionId(21), display(2, renewed)),
                (ConnectionId(22), display(2, renewed))
            ]
        );
        assert!(
            visibility
                .reconcile_overhead(slots, first_only, [0, 0], open)
                .is_empty()
        );

        assert_eq!(
            addressed(visibility.reconcile(slots, false)),
            [
                (ConnectionId(21), removed(2)),
                (ConnectionId(22), removed(1))
            ]
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, first_only, [2, 2], open)),
            [(ConnectionId(22), clear(2))]
        );

        let mut returning = visibility.reconcile(slots, true);
        returning.extend(visibility.reconcile_overhead(slots, first_only, [2, 2], open));
        assert_eq!(
            addressed(returning),
            [
                (ConnectionId(21), assigned(2, 2, b"Second", 88)),
                (ConnectionId(22), assigned(1, 1, b"First", 86)),
                (ConnectionId(22), display(1, updated)),
            ]
        );
        assert!(
            visibility
                .reconcile_overhead(slots, first_only, [2, 2], open)
                .is_empty()
        );
    }

    #[test]
    fn directed_overhead_suppression_keeps_shown_clear_and_preview_in_sync() {
        let mut visibility = PeerVisibility::default();
        let slots = [Some(snapshot(1, 21, 86)), Some(snapshot(2, 22, 88))];
        let shown = OverheadView {
            text: b"Shown",
            language: 0,
            revision: 1,
        };
        let suppressed = OverheadView {
            text: b"Suppressed",
            revision: 2,
            ..shown
        };
        let open = [false; 2];
        let blocked = [true, false];
        let shown_views = [None, Some(shown)];
        let suppressed_views = [None, Some(suppressed)];
        assert_eq!(visibility.reconcile(slots, true).len(), 2);
        assert_eq!(visibility.overhead_demand(slots, shown_views, open), [1, 1]);
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, shown_views, [1, 1], open)),
            [
                (ConnectionId(21), display(2, shown)),
                (ConnectionId(22), display(2, shown))
            ]
        );

        assert_eq!(
            visibility.overhead_demand(slots, shown_views, blocked),
            [0, 0]
        );
        assert!(
            visibility
                .reconcile_overhead(slots, shown_views, [2, 2], blocked)
                .is_empty()
        );
        // The bridge may preview an exact pending unblock before the relationship commits.
        assert_eq!(
            visibility.overhead_demand(slots, suppressed_views, open),
            [1, 1]
        );
        assert_eq!(
            visibility.overhead_demand(slots, suppressed_views, blocked),
            [0, 1]
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, suppressed_views, [0, 1], blocked)),
            [(ConnectionId(22), display(2, suppressed))]
        );
        assert_eq!(
            visibility.overhead_demand(slots, suppressed_views, open),
            [0, 0]
        );
        assert!(
            visibility
                .reconcile_overhead(slots, suppressed_views, [2, 2], open)
                .is_empty()
        );

        assert_eq!(
            visibility.overhead_demand(slots, [None; 2], blocked),
            [1, 1]
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, [None; 2], [0, 1], blocked)),
            [(ConnectionId(22), clear(2))]
        );
        assert_eq!(
            visibility.overhead_demand(slots, [None; 2], blocked),
            [1, 0]
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, [None; 2], [1, 1], blocked)),
            [(ConnectionId(21), clear(2))]
        );
        assert_eq!(visibility.overhead_demand(slots, [None; 2], open), [0, 0]);

        let fresh = OverheadView {
            revision: 3,
            ..suppressed
        };
        let fresh_views = [None, Some(fresh)];
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, fresh_views, [1, 1], blocked)),
            [(ConnectionId(22), display(2, fresh))]
        );
        assert_eq!(visibility.reconcile(slots, false).len(), 2);
        let mut returning = visibility.reconcile(slots, true);
        assert_eq!(visibility.overhead_demand(slots, fresh_views, open), [1, 0]);
        returning.extend(visibility.reconcile_overhead(slots, fresh_views, [1, 1], open));
        assert_eq!(
            addressed(returning),
            [
                (ConnectionId(21), assigned(2, 2, b"Second", 88)),
                (ConnectionId(22), assigned(1, 1, b"First", 86)),
                (ConnectionId(21), display(2, fresh)),
            ]
        );
        assert_eq!(visibility.overhead_demand(slots, [None; 2], open), [1, 1]);
        assert_eq!(
            addressed(visibility.reconcile(slots, false)),
            [
                (ConnectionId(21), removed(2)),
                (ConnectionId(22), removed(1))
            ]
        );
        assert_eq!(
            visibility.overhead_demand(slots, [None; 2], blocked),
            [0, 1]
        );
        assert_eq!(
            addressed(visibility.reconcile_overhead(slots, [None; 2], [2, 2], blocked)),
            [(ConnectionId(22), clear(2))]
        );
    }
}
