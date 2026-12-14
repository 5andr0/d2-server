use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
};

use crate::multi_peer::Peer;

use super::{
    PreparedResidentStateSpec, RoomIdentity, room_egress::RoomEdge, shared_frame::SharedFrame,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ResidentIdentity {
    pub(super) room: RoomIdentity,
    pub(super) unit_id: NonZeroU32,
}

#[derive(Clone, Copy)]
pub(super) struct ResidentViewer {
    pub(super) peer: Peer,
    pub(super) sees_room: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResidentChange {
    Assign,
    AssignWithState(u8),
    Withdraw,
    Expire,
    StateOn(u8),
    StateOff(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ResidentObservation {
    pub(super) peer: Peer,
    pub(super) resident: ResidentIdentity,
    pub(super) change: ResidentChange,
    pub(super) edge: Option<RoomEdge>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Dormant,
    Observed { since: u64 },
    Expired,
}

#[derive(Clone, Copy)]
struct ObservedViewer {
    peer: Peer,
    publication: Option<u64>,
}

#[derive(Clone, Copy)]
struct InteractionPrompt {
    after: NonZeroU64,
    armed_at: Option<u64>,
}

/// One authored resident of a prepared room. Losing sight of it does not replace it.
pub(super) struct RoomResident {
    id: ResidentIdentity,
    lifetime: NonZeroU64,
    state: State,
    unit_state: Option<PreparedResidentStateSpec>,
    active_unit_state: Option<u8>,
    interaction_prompt: Option<InteractionPrompt>,
    viewers: [Option<ObservedViewer>; 2],
    clock: SharedFrame,
    pending: Option<u64>,
}

impl RoomResident {
    pub(super) fn new(
        id: ResidentIdentity,
        lifetime: NonZeroU64,
        unit_state: Option<PreparedResidentStateSpec>,
        prompt_after: Option<NonZeroU64>,
    ) -> Self {
        Self {
            id,
            lifetime,
            state: State::Dormant,
            unit_state,
            active_unit_state: None,
            interaction_prompt: prompt_after.map(|after| InteractionPrompt {
                after,
                armed_at: None,
            }),
            viewers: [None; 2],
            clock: SharedFrame::default(),
            pending: None,
        }
    }

    pub(super) fn identity(&self) -> ResidentIdentity {
        self.id
    }

    pub(super) fn observed_since(&self) -> Option<u64> {
        match self.state {
            State::Observed { since } => Some(since),
            _ => None,
        }
    }

    pub(super) fn has_timed_state(&self) -> bool {
        self.unit_state.is_some()
    }

    /// Forget a connection after final unlink, including failures between accepted frames.
    pub(super) fn retire_viewer(&mut self, peer: Peer) {
        let Some(viewer) = self
            .viewers
            .iter_mut()
            .find(|viewer| viewer.is_some_and(|viewer| viewer.peer == peer))
        else {
            return;
        };
        let was_published = viewer
            .take()
            .is_some_and(|viewer| viewer.publication.is_some());
        if was_published
            && matches!(self.state, State::Observed { .. })
            && self
                .viewers
                .iter()
                .flatten()
                .all(|viewer| viewer.publication.is_none())
        {
            self.state = State::Dormant;
            self.active_unit_state = None;
        }
    }

    /// Stage a new host-accepted frame. Confirm the audience after movement and departure.
    pub(super) fn begin_frame(&mut self, frame: u32) -> io::Result<bool> {
        let Some(now) = self.clock.observe(frame)? else {
            return Ok(false);
        };
        self.pending = Some(now);
        Ok(true)
    }

    /// Return the viewer's last assignment while the staged frame can still walk to it.
    pub(super) fn walk_publication(&self, peer: Peer, frame: u32) -> Option<u64> {
        let now = self.pending.filter(|&now| now as u32 == frame)?;
        self.live_publication(peer, now)
    }

    fn live_publication(&self, peer: Peer, now: u64) -> Option<u64> {
        let State::Observed { since } = self.state else {
            return None;
        };
        if now - since >= self.lifetime.get() {
            return None;
        }

        self.viewers
            .iter()
            .flatten()
            .find(|viewer| viewer.peer == peer)
            .and_then(|viewer| viewer.publication)
    }

    /// Attempt once, before observation replaces the previous publication records.
    /// Candidates are exact ready peers that are currently in view and in range.
    pub(super) fn take_interaction_prompt(
        &mut self,
        frame: u32,
        candidates: [Option<Peer>; 2],
    ) -> Option<Peer> {
        let now = self.pending.filter(|&now| now as u32 == frame)?;
        let prompt = self.interaction_prompt?;
        if now - prompt.armed_at? < prompt.after.get() {
            return None;
        }
        self.interaction_prompt = None;
        let mut eligible = candidates
            .into_iter()
            .flatten()
            .filter(|&peer| self.live_publication(peer, now).is_some());
        let recipient = eligible.next()?;
        eligible.next().is_none().then_some(recipient)
    }

    /// Fixed seat order. An out-of-view but ready peer remains in the audience sample.
    pub(super) fn observe(
        &mut self,
        frame: u32,
        viewers: [Option<ResidentViewer>; 2],
    ) -> [Option<ResidentObservation>; 2] {
        let Some(now) = self.pending.filter(|&now| now as u32 == frame) else {
            return [None; 2];
        };
        self.pending = None;

        let has_viewer = viewers.iter().flatten().any(|viewer| viewer.sees_room);
        // An existing due event wins before the current room membership is applied.
        self.state = match self.state {
            State::Observed { since } if now - since >= self.lifetime.get() => State::Expired,
            State::Observed { .. } if !has_viewer => State::Dormant,
            State::Dormant if has_viewer => {
                if let Some(prompt) = &mut self.interaction_prompt {
                    prompt.armed_at.get_or_insert(now);
                }
                State::Observed { since: now }
            }
            state => state,
        };
        let observed = matches!(self.state, State::Observed { .. });
        // The state belongs to this resident lease and has no independent clock.
        // Compare by subtraction so a long duration needs no summed deadline.
        let unit_state = self.unit_state.and_then(|spec| {
            let State::Observed { since } = self.state else {
                return None;
            };
            let elapsed = (now - since).checked_sub(spec.activate_after.get())?;
            (elapsed < spec.duration.get()).then_some(spec.state)
        });
        let previous_unit_state = std::mem::replace(&mut self.active_unit_state, unit_state);
        let state_delta = match (previous_unit_state, unit_state) {
            (None, Some(state)) => Some(ResidentChange::StateOn(state)),
            (Some(state), None) => Some(ResidentChange::StateOff(state)),
            _ => None,
        };

        let previous_viewers = std::mem::take(&mut self.viewers);
        std::array::from_fn(|seat| {
            let viewer = viewers[seat]?;
            let previous = previous_viewers[seat].filter(|old| old.peer == viewer.peer);
            let previous_publication = previous.and_then(|old| old.publication);
            let sees_resident = observed && viewer.sees_room;
            self.viewers[seat] = Some(ObservedViewer {
                peer: viewer.peer,
                publication: sees_resident.then(|| previous_publication.unwrap_or(now)),
            });
            let (change, edge) = match (previous_publication.is_some(), sees_resident) {
                (false, true) => (
                    unit_state.map_or(ResidentChange::Assign, ResidentChange::AssignWithState),
                    previous.is_some().then_some(RoomEdge::Enter(self.id.room)),
                ),
                (true, false) if self.state == State::Expired => (ResidentChange::Expire, None),
                (true, false) => (ResidentChange::Withdraw, Some(RoomEdge::Exit(self.id.room))),
                (true, true) => (state_delta?, None),
                (false, false) => return None,
            };
            Some(ResidentObservation {
                peer: viewer.peer,
                resident: self.id,
                change,
                edge,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    use super::*;

    const ID: ResidentIdentity = ResidentIdentity {
        room: RoomIdentity {
            area: 1,
            tile: [17, 23],
        },
        unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
    };
    const UNIT_STATE: u8 = 0x2a;

    fn resident_with_state(lifetime: u64, activate_after: u64, duration: u64) -> RoomResident {
        RoomResident::new(
            ID,
            lifetime.try_into().unwrap(),
            Some(PreparedResidentStateSpec {
                state: UNIT_STATE,
                activate_after: activate_after.try_into().unwrap(),
                duration: duration.try_into().unwrap(),
            }),
            None,
        )
    }

    fn peer(seat: u16, connection: u64) -> Peer {
        Peer {
            identity: PeerIdentity(seat),
            connection: ConnectionId(connection),
        }
    }

    fn viewer(peer: Peer, sees_room: bool) -> Option<ResidentViewer> {
        Some(ResidentViewer { peer, sees_room })
    }

    fn reply(
        peer: Peer,
        change: ResidentChange,
        edge: Option<RoomEdge>,
    ) -> Option<ResidentObservation> {
        Some(ResidentObservation {
            peer,
            resident: ID,
            change,
            edge,
        })
    }

    fn turn(
        resident: &mut RoomResident,
        frame: u32,
        viewers: [Option<ResidentViewer>; 2],
    ) -> [Option<ResidentObservation>; 2] {
        resident.begin_frame(frame).unwrap();
        resident.observe(frame, viewers)
    }

    #[test]
    fn resident_prompt_selects_one_prior_viewer_and_leaves_the_co_due_state_intact() {
        use ResidentChange::{Assign, StateOn};

        let a = peer(1, 41);
        let b = peer(2, 42);
        let both = [viewer(a, true), viewer(b, true)];
        let candidate = [Some(a), None];
        let delay = NonZeroU64::new(3).unwrap();
        let mut resident = RoomResident::new(
            ID,
            NonZeroU64::new(12).unwrap(),
            Some(PreparedResidentStateSpec {
                state: UNIT_STATE,
                activate_after: delay,
                duration: NonZeroU64::new(2).unwrap(),
            }),
            Some(delay),
        );
        assert_eq!(
            turn(&mut resident, u32::MAX - 1, both),
            [reply(a, Assign, None), reply(b, Assign, None)],
        );
        resident.begin_frame(0).unwrap();
        assert_eq!(resident.take_interaction_prompt(0, candidate), None);
        assert_eq!(resident.observe(0, both), [None; 2]);

        resident.begin_frame(1).unwrap();
        assert_eq!(resident.take_interaction_prompt(2, candidate), None);
        assert_eq!(resident.take_interaction_prompt(1, candidate), Some(a));
        assert_eq!(resident.take_interaction_prompt(1, candidate), None);
        assert_eq!(
            resident.observe(1, both),
            [
                reply(a, StateOn(UNIT_STATE), None),
                reply(b, StateOn(UNIT_STATE), None),
            ],
        );
        resident.begin_frame(1).unwrap();
        assert_eq!(resident.take_interaction_prompt(1, candidate), None);
        resident.begin_frame(2).unwrap();
        assert_eq!(resident.take_interaction_prompt(2, candidate), None);
    }

    #[test]
    fn resident_prompt_is_quiet_for_default_absent_or_ambiguous_audiences() {
        let a = peer(1, 41);
        let b = peer(2, 42);
        let both = [viewer(a, true), viewer(b, true)];
        let delay = NonZeroU64::new(2).unwrap();
        let lifetime = NonZeroU64::new(12).unwrap();
        for (configured, candidates) in [
            (None, [Some(a), None]),
            (Some(delay), [None, None]),
            (Some(delay), [Some(a), Some(b)]),
        ] {
            let mut resident = RoomResident::new(ID, lifetime, None, configured);
            turn(&mut resident, 100, both);
            resident.begin_frame(103).unwrap();
            assert_eq!(resident.take_interaction_prompt(103, candidates), None);
            assert_eq!(resident.observe(103, both), [None; 2]);
            resident.begin_frame(104).unwrap();
            assert_eq!(resident.take_interaction_prompt(104, [Some(a), None]), None);
        }
    }

    #[test]
    fn resident_prompt_excludes_a_generation_first_assigned_on_the_due_frame() {
        use ResidentChange::Assign;

        let a = peer(1, 41);
        let replacement = peer(1, 42);
        let lifetime = NonZeroU64::new(12).unwrap();
        let delay = NonZeroU64::new(3).unwrap();
        for assigned_at in [12, 13, 14] {
            let mut resident = RoomResident::new(ID, lifetime, None, Some(delay));
            let new_view = [viewer(replacement, true), None];
            turn(&mut resident, 10, [viewer(a, true), None]);
            resident.retire_viewer(a);
            assert_eq!(turn(&mut resident, 11, [None; 2]), [None; 2]);

            for frame in 12..=15 {
                resident.begin_frame(frame).unwrap();
                let expected = (assigned_at < 13 && frame == 13).then_some(replacement);
                let (viewers, candidates) = if frame < assigned_at {
                    ([None; 2], [None; 2])
                } else {
                    (new_view, [Some(replacement), None])
                };
                assert_eq!(
                    resident.take_interaction_prompt(frame, candidates),
                    expected
                );
                let changes = if frame == assigned_at {
                    [reply(replacement, Assign, None), None]
                } else {
                    [None; 2]
                };
                assert_eq!(resident.observe(frame, viewers), changes);
            }
        }
    }

    #[test]
    fn resident_expiry_preempts_the_prompt_for_a_prior_viewer() {
        use ResidentChange::Expire;

        let a = peer(1, 41);
        let viewer = [viewer(a, true), None];
        let delay = NonZeroU64::new(3).unwrap();
        let mut resident = RoomResident::new(ID, delay, None, Some(delay));
        turn(&mut resident, 100, viewer);
        resident.begin_frame(103).unwrap();
        assert_eq!(resident.take_interaction_prompt(103, [Some(a), None]), None);
        assert_eq!(
            resident.observe(103, viewer),
            [reply(a, Expire, None), None]
        );
        resident.begin_frame(104).unwrap();
        assert_eq!(resident.take_interaction_prompt(104, [Some(a), None]), None);
    }

    #[test]
    fn last_viewer_retirement_cancels_and_reentry_rearms_the_same_resident() {
        use ResidentChange::{Assign, Expire, Withdraw};

        let a = peer(1, 41);
        let b = peer(2, 42);
        let replacement = peer(1, 43);
        let enter = Some(RoomEdge::Enter(ID.room));
        let exit = Some(RoomEdge::Exit(ID.room));
        let mut resident = RoomResident::new(ID, NonZeroU64::new(7).unwrap(), None, None);
        assert_eq!(resident.identity(), ID);
        assert_eq!(turn(&mut resident, 1, [None, viewer(b, false)]), [None; 2]);
        assert_eq!(resident.state, State::Dormant);

        for (frame, viewers, published, expected) in [
            (
                10,
                [viewer(a, true), viewer(b, false)],
                [None, None],
                [reply(a, Assign, None), None],
            ),
            (
                11,
                [viewer(a, true), viewer(b, true)],
                [Some(10), None],
                [None, reply(b, Assign, enter)],
            ),
            (
                12,
                [viewer(a, false), viewer(b, true)],
                [Some(10), Some(11)],
                [reply(a, Withdraw, exit), None],
            ),
            (
                13,
                [viewer(a, true), viewer(b, true)],
                [None, Some(11)],
                [reply(a, Assign, enter), None],
            ),
            (
                14,
                [viewer(a, true), viewer(b, false)],
                [Some(13), Some(11)],
                [None, reply(b, Withdraw, exit)],
            ),
        ] {
            resident.begin_frame(frame).unwrap();
            assert_eq!(
                [
                    resident.walk_publication(a, frame),
                    resident.walk_publication(b, frame),
                ],
                published
            );
            assert_eq!(resident.walk_publication(a, frame + 1), None);
            assert_eq!(resident.observe(frame, viewers), expected);
            assert_eq!(resident.walk_publication(a, frame), None);
            assert_eq!(resident.state, State::Observed { since: 10 });
        }

        let disjoint = [None, viewer(b, false)];
        assert_eq!(turn(&mut resident, 15, disjoint), [None; 2]);
        assert_eq!(resident.state, State::Dormant);
        assert_eq!(turn(&mut resident, 17, disjoint), [None; 2]);

        let returned = [viewer(replacement, true), viewer(b, false)];
        assert_eq!(
            turn(&mut resident, 18, returned),
            [reply(replacement, Assign, None), None]
        );
        resident.begin_frame(24).unwrap();
        assert_eq!(resident.walk_publication(replacement, 24), Some(18));
        assert_eq!(resident.walk_publication(a, 24), None);
        assert_eq!(resident.observe(24, returned), [None; 2]);

        resident.begin_frame(25).unwrap();
        assert_eq!(resident.walk_publication(replacement, 25), None);
        assert_eq!(
            resident.observe(25, returned),
            [reply(replacement, Expire, None), None]
        );
        assert_eq!(resident.state, State::Expired);
    }

    #[test]
    fn retiring_the_last_publication_rearms_the_resident_at_the_next_view() {
        use ResidentChange::{Assign, Expire, StateOn};

        let first = peer(1, 41);
        let replacement = peer(1, 43);
        let unseen = peer(2, 42);
        let initial_viewers = [viewer(first, true), viewer(unseen, false)];
        let next_viewers = [viewer(replacement, true), viewer(unseen, false)];
        let mut resident = resident_with_state(4, 1, 4);
        assert_eq!(
            turn(&mut resident, 100, initial_viewers),
            [reply(first, Assign, None), None]
        );
        assert_eq!(
            turn(&mut resident, 103, initial_viewers),
            [reply(first, StateOn(UNIT_STATE), None), None]
        );
        resident.retire_viewer(replacement);
        assert_eq!(resident.state, State::Observed { since: 100 });

        resident.retire_viewer(first);
        resident.retire_viewer(first);
        assert_eq!(resident.state, State::Dormant);
        assert_eq!(resident.active_unit_state, None);
        assert_eq!(
            turn(&mut resident, 104, next_viewers),
            [reply(replacement, Assign, None), None]
        );
        assert_eq!(
            turn(&mut resident, 105, next_viewers),
            [reply(replacement, StateOn(UNIT_STATE), None), None]
        );
        assert_eq!(turn(&mut resident, 107, next_viewers), [None; 2]);
        assert_eq!(
            turn(&mut resident, 108, next_viewers),
            [reply(replacement, Expire, None), None]
        );
        resident.retire_viewer(replacement);
        assert_eq!(resident.state, State::Expired);
        assert_eq!(turn(&mut resident, 109, next_viewers), [None; 2]);
    }

    #[test]
    fn retiring_one_publication_does_not_move_the_surviving_viewers_deadline() {
        use ResidentChange::{Assign, Expire};

        let first = peer(1, 41);
        let survivor = peer(2, 42);
        let remaining = [None, viewer(survivor, true)];
        let mut resident = RoomResident::new(ID, NonZeroU64::new(4).unwrap(), None, None);
        assert_eq!(
            turn(
                &mut resident,
                100,
                [viewer(first, true), viewer(survivor, true)]
            ),
            [reply(first, Assign, None), reply(survivor, Assign, None)]
        );

        resident.retire_viewer(first);
        assert_eq!(resident.state, State::Observed { since: 100 });
        resident.begin_frame(103).unwrap();
        assert_eq!(resident.walk_publication(first, 103), None);
        assert_eq!(resident.walk_publication(survivor, 103), Some(100));
        assert_eq!(resident.observe(103, remaining), [None; 2]);
        assert_eq!(
            turn(&mut resident, 104, remaining),
            [None, reply(survivor, Expire, None)]
        );
    }

    #[test]
    fn due_expiry_wins_before_exit_or_disconnect_and_suppresses_unseen_assignment() {
        use ResidentChange::{Assign, Expire};

        let a = peer(1, 41);
        let b = peer(2, 42);
        let replacement = peer(1, 43);
        for departing in [viewer(a, false), None] {
            let mut resident = RoomResident::new(ID, NonZeroU64::new(3).unwrap(), None, None);
            assert_eq!(
                turn(&mut resident, 100, [viewer(a, true), None]),
                [reply(a, Assign, None), None]
            );
            let expiry = departing.and(reply(a, Expire, None));
            assert_eq!(
                turn(&mut resident, 103, [departing, viewer(b, true)]),
                [expiry, None]
            );
            assert_eq!(resident.state, State::Expired);
            assert_eq!(
                turn(
                    &mut resident,
                    104,
                    [viewer(replacement, true), viewer(b, true)]
                ),
                [None; 2]
            );
        }
    }

    #[test]
    fn accepted_frame_wrap_and_same_seat_reuse_do_not_renew_a_live_lease() {
        use ResidentChange::{Assign, Expire};

        let a = peer(1, 41);
        let replacement = peer(1, 43);
        let mut resident = RoomResident::new(ID, NonZeroU64::new(2).unwrap(), None, None);
        assert_eq!(
            turn(&mut resident, u32::MAX - 1, [viewer(a, true), None]),
            [reply(a, Assign, None), None]
        );

        resident.begin_frame(u32::MAX).unwrap();
        assert_eq!(resident.observe(0, [None; 2]), [None; 2]);
        let current = [viewer(replacement, true), None];
        assert_eq!(
            resident.observe(u32::MAX, current),
            [reply(replacement, Assign, None), None]
        );
        assert_eq!(resident.observe(u32::MAX, current), [None; 2]);

        assert_eq!(
            turn(&mut resident, 0, current),
            [reply(replacement, Expire, None), None]
        );
        assert_eq!(turn(&mut resident, 0, current), [None; 2]);
        assert_eq!(turn(&mut resident, 1, current), [None; 2]);
    }

    #[test]
    fn resident_state_declares_late_live_snapshots_and_clears_continuing_viewers_once() {
        use ResidentChange::{Assign, AssignWithState, StateOff, StateOn, Withdraw};

        let a = peer(1, 41);
        let b = peer(2, 42);
        let visible = [viewer(a, true), viewer(b, true)];
        let b_away = [viewer(a, true), viewer(b, false)];
        let enter = Some(RoomEdge::Enter(ID.room));
        let exit = Some(RoomEdge::Exit(ID.room));
        let mut resident = resident_with_state(16, 3, 4);
        for (frame, viewers, active_state, expected) in [
            (100, b_away, None, [reply(a, Assign, None), None]),
            (102, b_away, None, [None; 2]),
            (
                103,
                visible,
                Some(UNIT_STATE),
                [
                    reply(a, StateOn(UNIT_STATE), None),
                    reply(b, AssignWithState(UNIT_STATE), enter),
                ],
            ),
            (104, visible, Some(UNIT_STATE), [None; 2]),
            (
                105,
                b_away,
                Some(UNIT_STATE),
                [None, reply(b, Withdraw, exit)],
            ),
            (
                106,
                visible,
                Some(UNIT_STATE),
                [None, reply(b, AssignWithState(UNIT_STATE), enter)],
            ),
            (
                107,
                visible,
                None,
                [
                    reply(a, StateOff(UNIT_STATE), None),
                    reply(b, StateOff(UNIT_STATE), None),
                ],
            ),
            (107, visible, None, [None; 2]),
            (108, visible, None, [None; 2]),
        ] {
            assert_eq!(
                turn(&mut resident, frame, viewers),
                expected,
                "frame {frame}"
            );
            assert_eq!(resident.active_unit_state, active_state, "frame {frame}");
        }
    }

    #[test]
    fn resident_state_never_transfers_deltas_across_connection_generations() {
        use ResidentChange::{Assign, AssignWithState, StateOff, StateOn};

        let a = peer(1, 41);
        let first = peer(2, 42);
        let second = peer(2, 43);
        let third = peer(2, 44);
        let mut resident = resident_with_state(16, 2, 2);
        assert_eq!(
            turn(&mut resident, 10, [viewer(a, true), viewer(first, true)]),
            [reply(a, Assign, None), reply(first, Assign, None)],
        );
        assert_eq!(
            turn(&mut resident, 12, [viewer(a, true), viewer(second, true)]),
            [
                reply(a, StateOn(UNIT_STATE), None),
                reply(second, AssignWithState(UNIT_STATE), None)
            ],
        );
        assert_eq!(
            turn(&mut resident, 14, [viewer(a, true), viewer(third, true)]),
            [
                reply(a, StateOff(UNIT_STATE), None),
                reply(third, Assign, None)
            ],
        );
        assert_eq!(
            turn(&mut resident, 15, [viewer(a, true), viewer(third, true)]),
            [None; 2]
        );
    }

    #[test]
    fn resident_state_skips_unobserved_interval_and_rearms_only_after_last_viewer_leaves() {
        use ResidentChange::{Assign, StateOff, StateOn, Withdraw};

        let a = peer(1, 41);
        let present = [viewer(a, true), None];
        let away = [viewer(a, false), None];
        let enter = Some(RoomEdge::Enter(ID.room));
        let exit = Some(RoomEdge::Exit(ID.room));
        let mut resident = resident_with_state(20, 2, 3);
        assert_eq!(
            turn(&mut resident, 10, present),
            [reply(a, Assign, None), None]
        );
        assert_eq!(turn(&mut resident, 16, present), [None; 2]);
        assert_eq!(resident.active_unit_state, None);
        assert_eq!(
            turn(&mut resident, 17, away),
            [reply(a, Withdraw, exit), None]
        );
        assert_eq!(
            turn(&mut resident, 20, present),
            [reply(a, Assign, enter), None]
        );
        assert_eq!(
            turn(&mut resident, 22, present),
            [reply(a, StateOn(UNIT_STATE), None), None]
        );
        assert_eq!(
            turn(&mut resident, 23, away),
            [reply(a, Withdraw, exit), None]
        );
        assert_eq!(resident.active_unit_state, None);
        assert_eq!(
            turn(&mut resident, 40, present),
            [reply(a, Assign, enter), None]
        );
        assert_eq!(
            turn(&mut resident, 42, present),
            [reply(a, StateOn(UNIT_STATE), None), None]
        );
        assert_eq!(
            turn(&mut resident, 45, present),
            [reply(a, StateOff(UNIT_STATE), None), None]
        );
    }

    #[test]
    fn resident_state_cannot_delay_resident_expiry_across_wrapping_labels() {
        use ResidentChange::{Assign, Expire, StateOn};

        let a = peer(1, 41);
        let b = peer(2, 42);
        let before = [viewer(a, true), viewer(b, false)];
        let expires = [viewer(a, false), viewer(b, true)];
        let mut resident = resident_with_state(4, 2, 2);
        assert_eq!(
            turn(&mut resident, u32::MAX - 2, before),
            [reply(a, Assign, None), None],
        );
        assert_eq!(
            turn(&mut resident, u32::MAX, before),
            [reply(a, StateOn(UNIT_STATE), None), None],
        );
        assert_eq!(turn(&mut resident, 0, before), [None; 2]);
        assert_eq!(
            turn(&mut resident, 1, expires),
            [reply(a, Expire, None), None]
        );
        assert_eq!(resident.active_unit_state, None);
        assert_eq!(turn(&mut resident, 2, expires), [None; 2]);
    }
}
