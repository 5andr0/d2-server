use super::{
    OwnerEncounter, OwnerEncounterState, Peer, PeerInput, PeerReply, PreparedActorCue,
    PreparedActorPatrolSpec, PreparedActorStep, PreparedOwnerEncounter, PreparedRoomTopology,
    RoomIdentity, RoomPlacement, ServerMessage, UNIT_MONSTER, assign_prepared_npc,
    prepared_npc_removal,
    room_egress::{RoomEdge, RoomReply},
    room_in_view,
    shared_frame::SharedFrame,
};
use d2_gs::skill_casts::CastPacket;
use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
};

use crate::seed::Seed;

mod target_run;
use target_run::TargetRun;

#[derive(Clone, Copy)]
pub(super) struct Viewer {
    peer: Peer,
    placement: RoomPlacement,
    in_view: bool,
    marker_in_view: bool,
}

#[derive(Clone, Copy)]
struct MarkerPublication {
    peer: Peer,
    frame: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CueState {
    Pending,
    Consumed { frame: u64 },
    Canceled,
}

struct ActorCue {
    config: PreparedActorCue,
    state: CueState,
    publications: [Option<MarkerPublication>; 2],
}

impl ActorCue {
    fn take_due(&mut self, now: u64, elapsed: Option<u64>, ended: bool) -> bool {
        if ended {
            self.state = CueState::Canceled;
        } else if self.state == CueState::Pending
            && elapsed.is_some_and(|elapsed| elapsed >= self.config.frame.get())
        {
            self.state = CueState::Consumed { frame: now };
            return true;
        }
        false
    }

    fn marker_live(&self, now: u64) -> bool {
        // The accepted-frame clock extends the wrapping labels. Compare elapsed
        // time so a long authored hold cannot overflow an absolute deadline.
        match (self.state, self.config.marker_hold_after_cue) {
            (CueState::Canceled, _) => false,
            (CueState::Consumed { frame }, Some(hold)) => now - frame < hold.get(),
            _ => true,
        }
    }

    fn observe_marker(
        &mut self,
        seat: usize,
        viewer: Viewer,
        now: u64,
        active: bool,
        queue: &mut impl FnMut(ServerMessage, Option<RoomEdge>),
    ) -> bool {
        let previous = self.publications[seat].take();
        let previous = previous.filter(|publication| publication.peer == viewer.peer);
        let visible = active && viewer.marker_in_view && self.marker_live(now);
        let room = self.config.marker.room;
        let unit_id = self.config.marker_unit_id;
        match (previous, visible) {
            (None, true) => {
                queue(
                    assign_prepared_npc(
                        unit_id,
                        self.config.marker_class_id,
                        self.config.marker.position,
                    ),
                    Some(RoomEdge::Enter(room)),
                );
                self.publications[seat] = Some(MarkerPublication {
                    peer: viewer.peer,
                    frame: now,
                });
            }
            (Some(publication), true) => self.publications[seat] = Some(publication),
            (Some(_), false) => queue(
                ServerMessage::RemoveUnit(prepared_npc_removal(unit_id)),
                (!viewer.marker_in_view).then_some(RoomEdge::Exit(room)),
            ),
            (None, false) => {}
        }
        visible && previous.is_some_and(|publication| publication.frame < now)
    }

    fn packet(&self, caster_id: u32, marker_known: bool) -> ServerMessage {
        let skill = self.config.skill;
        let level = self.config.level;
        let cast = if marker_known {
            CastPacket::OnUnit {
                queued: true,
                unit_type: UNIT_MONSTER,
                unit_id: caster_id,
                skill,
                level,
                target_type: UNIT_MONSTER,
                target_id: self.config.marker_unit_id.get(),
                item_effect: 0,
            }
        } else {
            let [x, y] = self.config.marker.position;
            CastPacket::AtPoint {
                queued: true,
                unit_type: UNIT_MONSTER,
                unit_id: caster_id,
                skill: u32::from(skill),
                level,
                x,
                y,
                item_effect: 0,
            }
        };
        ServerMessage::Cast(cast)
    }
}

struct ActorPatrol {
    seed: Seed,
    period: NonZeroU64,
    next_attempt: Option<u64>,
}

impl ActorPatrol {
    fn new(spec: PreparedActorPatrolSpec) -> Self {
        Self {
            seed: Seed::from_words(spec.seed as u32, (spec.seed >> 32) as u32),
            period: spec.period,
            next_attempt: Some(spec.first_delay.get()),
        }
    }

    fn take_due(&mut self, elapsed: u64, [x, y]: [u16; 2]) -> Option<[u16; 2]> {
        if elapsed < self.next_attempt? {
            return None;
        }
        // Rearm from the accepted attempt even if its coordinate or cell is blocked.
        // A skipped frame label never causes multiple attempts on the same frame.
        self.next_attempt = elapsed.checked_add(self.period.get());
        // Draw indices 0 through 3 are +X, +Y, -X, -Y in world subtiles.
        const DIRECTIONS: [[i16; 2]; 4] = [[1, 0], [0, 1], [-1, 0], [0, -1]];
        let [dx, dy] = DIRECTIONS[self.seed.draw_below(DIRECTIONS.len() as i32) as usize];
        Some([x.checked_add_signed(dx)?, y.checked_add_signed(dy)?])
    }
}

/// One authored target for this application, bound once to the ready primary.
pub(super) struct PairedEncounter {
    encounter: OwnerEncounter,
    actor_step: Option<PreparedActorStep>,
    actor_patrol: Option<ActorPatrol>,
    target_run: Option<Box<TargetRun>>,
    actor_cue: Option<ActorCue>,
    bound: Option<(Peer, u64)>,
    advertised: [Option<Peer>; 2],
    clock: SharedFrame,
    pending: Option<(u64, bool)>,
}

impl PairedEncounter {
    pub(super) fn new(
        room: RoomIdentity,
        config: PreparedOwnerEncounter,
        actor_step: Option<PreparedActorStep>,
        actor_cue: Option<PreparedActorCue>,
    ) -> Self {
        Self {
            encounter: OwnerEncounter::new(room, config, None),
            actor_step,
            actor_patrol: None,
            target_run: None,
            actor_cue: actor_cue.map(|config| ActorCue {
                config,
                state: CueState::Pending,
                publications: [None; 2],
            }),
            bound: None,
            advertised: [None; 2],
            clock: SharedFrame::default(),
            pending: None,
        }
    }

    pub(super) fn new_with_patrol(
        room: RoomIdentity,
        config: PreparedOwnerEncounter,
        patrol: PreparedActorPatrolSpec,
        actor_cue: Option<PreparedActorCue>,
    ) -> Self {
        let mut encounter = Self::new(room, config, None, actor_cue);
        encounter.actor_patrol = Some(ActorPatrol::new(patrol));
        encounter
    }

    /// Capture the configured drop cell before any authored actor steps.
    pub(super) fn loot_placement(&self) -> RoomPlacement {
        RoomPlacement {
            room: self.encounter.room,
            position: self
                .encounter
                .target
                .expect("configured paired target")
                .position,
        }
    }

    pub(super) fn owner_has_zero_life(&self, peer: Peer) -> bool {
        self.bound.is_some_and(|(owner, _)| owner == peer) && self.encounter.target_life_q8 == 0
    }

    pub(super) fn is_defeated(&self) -> bool {
        matches!(self.encounter.state, OwnerEncounterState::Defeated)
    }

    pub(super) fn begin_frame(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<()> {
        let now = self.clock.observe(frame)?;
        self.pending = now.map(|now| {
            let target = self.encounter.target.expect("configured paired target");
            let strike = matches!(self.encounter.state, OwnerEncounterState::Active(_))
                && self.bound.is_some_and(|(owner, _)| {
                    self.advertised[0] == Some(owner)
                        && inputs
                            .iter()
                            .any(|input| input.peer == owner && target.matches_cast(&input.message))
                });
            (now, strike)
        });
        Ok(())
    }

    pub(super) fn viewer(
        &self,
        peer: Peer,
        placement: RoomPlacement,
        topology: &PreparedRoomTopology,
    ) -> Viewer {
        Viewer {
            peer,
            placement,
            in_view: room_in_view(topology, placement.room, self.encounter.room),
            marker_in_view: self
                .actor_cue
                .as_ref()
                .is_some_and(|cue| room_in_view(topology, placement.room, cue.config.marker.room)),
        }
    }

    pub(super) fn uses_unit_id(&self, id: NonZeroU32) -> bool {
        // Reserve configured IDs for the whole host, including an unpublished cue marker.
        self.encounter
            .target
            .is_some_and(|target| target.spec.unit_id == id)
            || self
                .actor_cue
                .as_ref()
                .is_some_and(|cue| cue.config.marker_unit_id == id)
    }

    pub(super) fn retire(&mut self, peer: Peer) {
        for entry in &mut self.advertised {
            if *entry == Some(peer) {
                *entry = None;
            }
        }
        let owner_left = self.bound.is_some_and(|(owner, _)| owner == peer);
        if let Some(cue) = &mut self.actor_cue {
            for entry in &mut cue.publications {
                if entry.is_some_and(|publication| publication.peer == peer) {
                    *entry = None;
                }
            }
            if owner_left {
                cue.state = CueState::Canceled;
            }
        }
        if owner_left {
            self.encounter.state = OwnerEncounterState::Finished;
            self.target_run = None;
            self.actor_step = None;
            self.actor_patrol = None;
        }
    }

    pub(super) fn observe(
        &mut self,
        viewers: [Option<Viewer>; 2],
        placements: [Option<RoomPlacement>; 2],
        blocked_latch: Option<RoomPlacement>,
        can_step: impl Fn(RoomIdentity, [u16; 2]) -> bool,
        replies: &mut Vec<RoomReply>,
    ) {
        let Some((now, strike)) = self.pending.take() else {
            return;
        };
        let previous_health = match &self.encounter.state {
            OwnerEncounterState::Active(actor) => Some((actor.actor_health(), actor.actor_life())),
            _ => None,
        };
        let was_active = previous_health.is_some();
        let was_defeated = matches!(self.encounter.state, OwnerEncounterState::Defeated);
        let mut private = Vec::new();
        let stepped = match self.step_primary(viewers[0], now, strike, blocked_latch, &mut private)
        {
            Ok(stepped) => stepped,
            Err(error) => {
                // A committed room exit or lethal strike can preempt a due rearm. On checked
                // failure retire only this actor, before publishing any partial step.
                eprintln!("paired authored encounter ended: {error}");
                self.encounter.state = OwnerEncounterState::Finished;
                false
            }
        };
        let active = matches!(self.encounter.state, OwnerEncounterState::Active(_));
        let defeated = matches!(self.encounter.state, OwnerEncounterState::Defeated);
        let ended = defeated || matches!(self.encounter.state, OwnerEncounterState::Finished);
        let resident = was_active && active;
        let actor_room = self.encounter.room;
        let elapsed = self
            .bound
            .filter(|_| active)
            .map(|(_, origin)| now - origin);
        let destination = if ended {
            self.target_run = None;
            self.actor_step = None;
            self.actor_patrol = None;
            None
        } else {
            // Commands and existing attack timers have already settled this frame.
            // Take the due step or draw once before checking the destination.
            self.actor_step
                .take_if(|step| elapsed.is_some_and(|elapsed| elapsed >= step.frame.get()))
                .map(|step| step.destination)
                .or_else(|| {
                    let patrol = self.actor_patrol.as_mut()?;
                    let target = self.encounter.target.expect("configured paired target");
                    let destination = patrol.take_due(elapsed?, target.position)?;
                    let occupied = placements.into_iter().flatten().any(|placement| {
                        placement.room == actor_room && placement.position == destination
                    });
                    (!occupied).then_some(destination)
                })
        };
        let movement = destination
            .filter(|&position| can_step(actor_room, position))
            .and_then(|position| self.encounter.commit_actor_step(position));
        let cue_due = self
            .actor_cue
            .as_mut()
            .is_some_and(|cue| cue.take_due(now, elapsed, ended));
        let run =
            elapsed.and_then(|elapsed| self.advance_target_run(now, elapsed, placements, can_step));
        let target = self.encounter.target.expect("configured paired target");
        let hit = match (&self.encounter.state, previous_health) {
            (OwnerEncounterState::Active(actor), Some((previous_health, previous_life)))
                if actor.actor_health() < previous_health =>
            {
                let life = actor.actor_life();
                (life != previous_life).then_some(CastPacket::UnitHit {
                    unit_type: UNIT_MONSTER,
                    unit_id: target.spec.unit_id.get(),
                    message: 0x13,
                    hit_class: 0,
                    life: life.0 - u8::from(life.0 > 1),
                })
            }
            _ => None,
        };
        for (seat, viewer) in viewers.into_iter().enumerate() {
            let old = self.advertised[seat].take();
            let Some(viewer) = viewer else {
                if let Some(cue) = &mut self.actor_cue {
                    cue.publications[seat] = None;
                }
                continue;
            };
            let known = old == Some(viewer.peer);
            let mut queue = |message, edge| {
                replies.push(RoomReply {
                    reply: PeerReply {
                        to: viewer.peer.connection,
                        message,
                    },
                    edge,
                    previous_room_update: false,
                });
            };
            if seat == 0 && stepped {
                // Keep the original owner's assignment/life/defeat/withdraw order.
                for message in private.drain(..) {
                    queue(message, None);
                }
                if active || defeated {
                    self.advertised[seat] = Some(viewer.peer);
                }
            } else if viewer.in_view
                && let OwnerEncounterState::Active(actor) = &self.encounter.state
            {
                if !known {
                    // The room writer matches this candidate to this recipient's
                    // actual delta. A newly ready viewer can have no matching entry.
                    let edge = (resident && old.is_none()).then_some(RoomEdge::Enter(actor_room));
                    queue(target.assign(actor.actor_life()), edge);
                }
                self.advertised[seat] = Some(viewer.peer);
            } else if viewer.in_view && defeated && known {
                if was_active {
                    queue(target.defeat(), None);
                }
                // Known viewers retain the defeated visual until it leaves their view.
                self.advertised[seat] = Some(viewer.peer);
            } else if known {
                // A previously shown defeated actor still belongs to its room.
                let viewport_exit = resident || (was_defeated && defeated);
                queue(
                    target.withdraw(),
                    viewport_exit.then_some(RoomEdge::Exit(actor_room)),
                );
            }
            if known && viewer.in_view {
                if let Some(message) = &movement {
                    queue(message.clone(), None);
                }
            }
            if let Some(cue) = &mut self.actor_cue {
                let marker_known = cue.observe_marker(seat, viewer, now, active, &mut queue);
                if known && viewer.in_view {
                    if let Some(run) = &run {
                        queue(run.packet(marker_known), None);
                    }
                    if cue_due {
                        queue(cue.packet(target.spec.unit_id.get(), marker_known), None);
                    }
                }
            }
            if known && viewer.in_view && let Some(hit) = hit {
                queue(ServerMessage::Cast(hit), None);
            }
        }
    }

    fn step_primary(
        &mut self,
        primary: Option<Viewer>,
        now: u64,
        strike: bool,
        blocked_latch: Option<RoomPlacement>,
        private: &mut Vec<ServerMessage>,
    ) -> io::Result<bool> {
        let Some(primary) = primary else {
            if self.bound.is_some() {
                self.encounter.state = OwnerEncounterState::Finished;
            }
            return Ok(false);
        };
        let (owner, origin) = *self.bound.get_or_insert((primary.peer, now));
        if primary.peer != owner || primary.placement.room != self.encounter.room {
            self.encounter.state = OwnerEncounterState::Finished;
            return Ok(false);
        }
        if matches!(
            self.encounter.state,
            OwnerEncounterState::Finished | OwnerEncounterState::Defeated
        ) {
            return Ok(false);
        }
        // The accepted frame has already released any latch entering Operating.
        let strike = strike
            && !blocked_latch.is_some_and(|latch| {
                let target = self.encounter.target.expect("configured paired target");
                latch.room == self.encounter.room
                    && lies_between_on_cardinal_axis(
                        primary.placement.position,
                        latch.position,
                        target.position,
                    )
            });
        // SharedFrame checks monotonicity before delivery; this generation starts at zero.
        self.encounter
            .advance(now - origin, primary.placement, strike, private)?;
        Ok(true)
    }
}

fn lies_between_on_cardinal_axis(
    [from_x, from_y]: [u16; 2],
    [point_x, point_y]: [u16; 2],
    [to_x, to_y]: [u16; 2],
) -> bool {
    let between = |from: u16, point, to| from.min(to) < point && point < from.max(to);
    (from_x == point_x && point_x == to_x && between(from_y, point_y, to_y))
        || (from_y == point_y && point_y == to_y && between(from_x, point_x, to_x))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::{
        PreparedEncounterSpec, PreparedEncounterTarget, PreparedEncounterTargetSpec,
    };
    use crate::multi_peer::{ConnectionId, PeerIdentity};
    use d2_gs::{d2gs_messages::ClientMessage, skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget}};
    use std::{cell::Cell, num::NonZeroU64};

    impl PairedEncounter {
        pub(in crate::character) fn committed_life_q8_for_test(&self) -> u16 {
            self.encounter.target_life_q8
        }
    }

    const MARKER_ROOM: RoomIdentity = RoomIdentity {
        area: 1,
        tile: [19, 23],
    };
    const MARKER_ASSIGNMENT: [u8; 14] = [
        0xac, 0x44, 0x33, 0x22, 0x11, 3, 0, 95, 0, 118, 0, 128, 14, 1,
    ];
    const MARKER_REMOVAL: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];
    const QUEUED_TARGET: [u8; 16] = [
        0x99, 1, 37, 0, 0, 0, 0x34, 0x12, 7, 1, 0x44, 0x33, 0x22, 0x11, 0, 0,
    ];
    const QUEUED_POINT: [u8; 17] = [
        0x9a, 1, 37, 0, 0, 0, 0x34, 0x12, 0, 0, 7, 95, 0, 118, 0, 0, 0,
    ];

    fn fixture(period: u64) -> (PairedEncounter, Viewer, Viewer) {
        prepared_fixture(period, 2, 0, None, None)
    }

    fn timed_step() -> PreparedActorStep {
        PreparedActorStep {
            frame: 2_u64.try_into().unwrap(),
            destination: [11, 15],
        }
    }

    fn timed_fixture(first_action_delay: u64, seed: u64) -> (PairedEncounter, Viewer, Viewer) {
        prepared_fixture(8, first_action_delay, seed, Some(timed_step()), None)
    }

    fn cue_fixture(
        first_action_delay: u64,
        actor_step: Option<PreparedActorStep>,
        marker_hold_after_cue: Option<NonZeroU64>,
    ) -> (PairedEncounter, Viewer, Viewer) {
        let (actor, primary, mut secondary) = prepared_fixture(
            8,
            first_action_delay,
            0,
            actor_step,
            Some(PreparedActorCue {
                frame: 2_u64.try_into().unwrap(),
                skill: 0x1234,
                level: 7,
                marker: RoomPlacement {
                    room: MARKER_ROOM,
                    position: [95, 118],
                },
                marker_unit_id: 0x1122_3344_u32.try_into().unwrap(),
                marker_class_id: 3,
                marker_hold_after_cue,
            }),
        );
        secondary.marker_in_view = true;
        (actor, primary, secondary)
    }

    fn prepared_fixture(
        period: u64,
        first_action_delay: u64,
        seed: u64,
        actor_step: Option<PreparedActorStep>,
        actor_cue: Option<PreparedActorCue>,
    ) -> (PairedEncounter, Viewer, Viewer) {
        let room = RoomIdentity {
            area: 1,
            tile: [2, 3],
        };
        let spec = PreparedEncounterSpec {
            actor_position: [10, 15],
            actor_health: 1_u32.try_into().unwrap(),
            initial_target_life_q8: 512_u16.try_into().unwrap(),
            first_action_delay: first_action_delay.try_into().unwrap(),
            action_period: period.try_into().unwrap(),
            action_radius: 1,
            seed,
        };
        let target = PreparedEncounterTarget::new(
            PreparedEncounterTargetSpec {
                unit_id: 37_u32.try_into().unwrap(),
                class_id: 2,
                strike_damage: 1_u32.try_into().unwrap(),
                strike_radius: 1,
                strike_recovery: 1_u64.try_into().unwrap(),
            },
            spec.actor_position,
        )
        .unwrap();
        let viewer = |seat: u16| Viewer {
            peer: Peer {
                identity: PeerIdentity(seat),
                connection: ConnectionId(u64::from(seat)),
            },
            placement: RoomPlacement {
                room,
                position: [10, 15],
            },
            in_view: true,
            marker_in_view: false,
        };
        (
            PairedEncounter::new(
                room,
                PreparedOwnerEncounter {
                    spec,
                    target: Some(target),
                },
                actor_step,
                actor_cue,
            ),
            viewer(1),
            viewer(2),
        )
    }

    fn strike(peer: Peer) -> PeerInput {
        PeerInput::sent(
            peer,
            ClientMessage::Cast(CastCommand {
                hand: CastHand::Left,
                repeat: CastRepeat::Press,
                stand: false,
                target: CastTarget::Unit {
                    unit_type: 1,
                    unit_id: 37,
                },
            }),
            true,
        )
    }

    fn turn(
        actor: &mut PairedEncounter,
        frame: u32,
        inputs: &[PeerInput],
        a: Viewer,
        b: Viewer,
    ) -> Vec<(ConnectionId, u8, Option<RoomEdge>)> {
        delivery(&frame_replies(
            actor,
            frame,
            inputs,
            [Some(a), Some(b)],
            |_, _| false,
        ))
    }

    fn delivery(replies: &[RoomReply]) -> Vec<(ConnectionId, u8, Option<RoomEdge>)> {
        replies
            .iter()
            .map(|tagged| (tagged.reply.to, tagged.reply.message.opcode(), tagged.edge))
            .collect()
    }

    fn frame_replies(
        actor: &mut PairedEncounter,
        frame: u32,
        inputs: &[PeerInput],
        viewers: [Option<Viewer>; 2],
        can_step: impl Fn(RoomIdentity, [u16; 2]) -> bool,
    ) -> Vec<RoomReply> {
        actor.begin_frame(frame, inputs).unwrap();
        let mut replies = Vec::new();
        let placements = viewers.map(|viewer| viewer.map(|viewer| viewer.placement));
        actor.observe(viewers, placements, None, can_step, &mut replies);
        replies
    }

    #[test]
    fn authored_owner_life_uses_strict_attribute_width_boundaries() {
        // An absolute attribute at the boundary uses the next wider encoding.
        for (life_q8, expected) in [
            (0x00fe, &[0x1d, 6, 0xfe][..]),
            (0x00ff, &[0x1e, 6, 0xff, 0]),
            (0xfffe, &[0x1e, 6, 0xfe, 0xff]),
            (0xffff, &[0x1f, 6, 0xff, 0xff, 0, 0]),
        ] {
            let (mut actor, primary, sibling) = prepared_fixture(64, 6, 0, None, None);
            let OwnerEncounterState::Pending(spec) = actor.encounter.state else {
                panic!("expected an unbound prepared encounter");
            };
            actor.encounter = OwnerEncounter::new(
                actor.encounter.room,
                PreparedOwnerEncounter {
                    spec: PreparedEncounterSpec {
                        initial_target_life_q8: life_q8.try_into().unwrap(),
                        ..spec
                    },
                    target: actor.encounter.target,
                },
                None,
            );
            let replies = frame_replies(
                &mut actor,
                10,
                &[],
                [Some(primary), Some(sibling)],
                |_, _| unreachable!("no actor movement is configured"),
            );
            assert_eq!(actor.encounter.target_life_q8, life_q8);
            assert_eq!(
                delivery(&replies),
                [
                    (primary.peer.connection, 0xac, None),
                    (primary.peer.connection, expected[0], None),
                    (sibling.peer.connection, 0xac, None),
                ],
                "life {life_q8:#06x}",
            );
            assert_eq!(
                replies[1].reply.message.encode(),
                expected,
                "life {life_q8:#06x}"
            );
        }
    }

    #[test]
    fn authored_cue_emits_each_known_viewers_literal_wire_form_once() {
        let (mut actor, a, b) = cue_fixture(8, None, None);
        let viewers = [Some(a), Some(b)];
        let initial = frame_replies(&mut actor, 10, &[], viewers, |_, _| unreachable!());
        assert_eq!(
            delivery(&initial),
            [
                (a.peer.connection, 0xac, None),
                (a.peer.connection, 0x1e, None),
                (b.peer.connection, 0xac, None),
                (b.peer.connection, 0xac, Some(RoomEdge::Enter(MARKER_ROOM))),
            ]
        );
        assert_eq!(initial[3].reply.message.encode(), MARKER_ASSIGNMENT);
        assert!(turn(&mut actor, 11, &[], a, b).is_empty());

        let due = frame_replies(&mut actor, 12, &[], viewers, |_, _| unreachable!());
        assert_eq!(
            delivery(&due),
            [
                (a.peer.connection, 0x9a, None),
                (b.peer.connection, 0x99, None)
            ]
        );
        assert_eq!(due[0].reply.message.encode(), QUEUED_POINT);
        assert_eq!(due[1].reply.message.encode(), QUEUED_TARGET);
        assert_eq!(actor.encounter.target_life_q8, 512);
        assert_eq!(actor.encounter.target.unwrap().position, [10, 15]);
        assert!(turn(&mut actor, 12, &[], a, b).is_empty());
        assert!(turn(&mut actor, 13, &[], a, b).is_empty());
    }

    #[test]
    fn authored_cue_marker_hold_starts_on_the_consumed_frame() {
        for marker_in_view in [true, false] {
            let (mut actor, a, mut b) = cue_fixture(8, None, NonZeroU64::new(3));
            turn(&mut actor, 10, &[], a, b);
            assert!(turn(&mut actor, 11, &[], a, b).is_empty());

            // Frame 12 is absent. Consumption at 13 retains the marker through 15.
            let cue = frame_replies(
                &mut actor,
                13,
                &[],
                [Some(a), Some(b)],
                |_, _| unreachable!(),
            );
            assert_eq!(
                delivery(&cue),
                [
                    (a.peer.connection, 0x9a, None),
                    (b.peer.connection, 0x99, None)
                ]
            );
            assert_eq!(cue[1].reply.message.encode(), QUEUED_TARGET);
            assert!(turn(&mut actor, 15, &[], a, b).is_empty());

            b.marker_in_view = marker_in_view;
            let expiry = frame_replies(
                &mut actor,
                16,
                &[],
                [Some(a), Some(b)],
                |_, _| unreachable!(),
            );
            let edge = (!marker_in_view).then_some(RoomEdge::Exit(MARKER_ROOM));
            assert_eq!(delivery(&expiry), [(b.peer.connection, 0x0a, edge)]);
            assert_eq!(expiry[0].reply.message.encode(), MARKER_REMOVAL);
            assert!(matches!(
                actor.encounter.state,
                OwnerEncounterState::Active(_)
            ));

            b.peer.connection = ConnectionId(12);
            b.marker_in_view = true;
            assert_eq!(
                turn(&mut actor, 17, &[], a, b),
                [(b.peer.connection, 0xac, None)]
            );
        }
    }

    #[test]
    fn late_ready_viewer_sees_an_unexpired_cue_marker_across_frame_wrap() {
        let (mut actor, a, b) = cue_fixture(8, None, NonZeroU64::new(3));
        let primary = [Some(a), None];
        let both = [Some(a), Some(b)];
        frame_replies(
            &mut actor,
            u32::MAX - 2,
            &[],
            primary,
            |_, _| unreachable!(),
        );
        let cue = frame_replies(&mut actor, u32::MAX, &[], primary, |_, _| unreachable!());
        assert_eq!(delivery(&cue), [(a.peer.connection, 0x9a, None)]);
        assert_eq!(cue[0].reply.message.encode(), QUEUED_POINT);

        let late = frame_replies(&mut actor, 0, &[], both, |_, _| unreachable!());
        assert_eq!(
            delivery(&late),
            [
                (
                    b.peer.connection,
                    0xac,
                    Some(RoomEdge::Enter(a.placement.room))
                ),
                (b.peer.connection, 0xac, Some(RoomEdge::Enter(MARKER_ROOM))),
            ]
        );
        assert_eq!(late[1].reply.message.encode(), MARKER_ASSIGNMENT);
        assert!(turn(&mut actor, 1, &[], a, b).is_empty());

        let expiry = frame_replies(&mut actor, 2, &[], both, |_, _| unreachable!());
        assert_eq!(delivery(&expiry), [(b.peer.connection, 0x0a, None)]);
        assert_eq!(expiry[0].reply.message.encode(), MARKER_REMOVAL);
        assert!(turn(&mut actor, 3, &[], a, b).is_empty());
    }

    #[test]
    fn authored_cue_uses_coordinates_for_a_same_frame_marker_assignment() {
        let (mut actor, a, mut b) = cue_fixture(8, None, None);
        b.marker_in_view = false;
        turn(&mut actor, 10, &[], a, b);
        b.marker_in_view = true;
        let due = frame_replies(
            &mut actor,
            12,
            &[],
            [Some(a), Some(b)],
            |_, _| unreachable!(),
        );
        assert_eq!(
            delivery(&due),
            [
                (a.peer.connection, 0x9a, None),
                (b.peer.connection, 0xac, Some(RoomEdge::Enter(MARKER_ROOM))),
                (b.peer.connection, 0x9a, None),
            ]
        );
        assert_eq!(due[1].reply.message.encode(), MARKER_ASSIGNMENT);
        assert_eq!(due[2].reply.message.encode(), QUEUED_POINT);
        assert!(turn(&mut actor, 13, &[], a, b).is_empty());
    }

    #[test]
    fn authored_cue_uses_coordinates_after_marker_leaves_current_view() {
        let (mut actor, a, mut b) = cue_fixture(8, None, None);
        turn(&mut actor, 10, &[], a, b);
        b.marker_in_view = false;
        let due = frame_replies(
            &mut actor,
            12,
            &[],
            [Some(a), Some(b)],
            |_, _| unreachable!(),
        );
        assert_eq!(
            delivery(&due),
            [
                (a.peer.connection, 0x9a, None),
                (b.peer.connection, 0x0a, Some(RoomEdge::Exit(MARKER_ROOM))),
                (b.peer.connection, 0x9a, None),
            ]
        );
        assert_eq!(due[1].reply.message.encode(), MARKER_REMOVAL);
        assert_eq!(due[2].reply.message.encode(), QUEUED_POINT);
    }

    #[test]
    fn authored_cue_skips_unready_replacement_and_out_of_view_caster_recipients() {
        for (ready, replacement) in [(false, false), (true, false), (true, true)] {
            let (mut actor, a, mut b) = cue_fixture(8, None, None);
            turn(&mut actor, 10, &[], a, b);
            if replacement {
                b.peer.connection = ConnectionId(12);
            } else {
                b.in_view = false;
            }
            let viewers = [Some(a), ready.then_some(b)];
            let due = frame_replies(&mut actor, 12, &[], viewers, |_, _| unreachable!());
            let mut expected = vec![(a.peer.connection, 0x9a, None)];
            if ready {
                if replacement {
                    expected.push((b.peer.connection, 0xac, None));
                    expected.push((b.peer.connection, 0xac, Some(RoomEdge::Enter(MARKER_ROOM))));
                } else {
                    expected.push((
                        b.peer.connection,
                        0x0a,
                        Some(RoomEdge::Exit(a.placement.room)),
                    ));
                }
            }
            assert_eq!(delivery(&due), expected);

            b.in_view = true;
            let mut expected = Vec::new();
            if !replacement {
                expected.push((
                    b.peer.connection,
                    0xac,
                    Some(RoomEdge::Enter(a.placement.room)),
                ));
            }
            if !ready {
                expected.push((b.peer.connection, 0xac, Some(RoomEdge::Enter(MARKER_ROOM))));
            }
            assert_eq!(turn(&mut actor, 13, &[], a, b), expected);
        }
    }

    #[test]
    fn authored_cue_uses_first_accepted_frame_after_a_skipped_rolled_deadline() {
        let (mut actor, a, b) = cue_fixture(8, None, None);
        turn(&mut actor, u32::MAX - 1, &[], a, b);
        assert!(turn(&mut actor, u32::MAX, &[], a, b).is_empty());
        assert_eq!(
            turn(&mut actor, 1, &[], a, b),
            [
                (a.peer.connection, 0x9a, None),
                (b.peer.connection, 0x99, None),
            ]
        );
        assert!(turn(&mut actor, 1, &[], a, b).is_empty());
        assert!(turn(&mut actor, 2, &[], a, b).is_empty());
    }

    #[test]
    fn authored_cue_cancels_on_same_frame_lethal_input_and_retires_marker() {
        let (mut actor, a, b) = cue_fixture(2, Some(timed_step()), None);
        let viewers = [Some(a), Some(b)];
        turn(&mut actor, 10, &[], a, b);
        let due = frame_replies(
            &mut actor,
            12,
            &[strike(a.peer)],
            viewers,
            |_, _| unreachable!(),
        );
        assert_eq!(
            delivery(&due),
            [
                (a.peer.connection, 0x69, None),
                (b.peer.connection, 0x69, None),
                (b.peer.connection, 0x0a, None),
            ]
        );
        assert_eq!(due[2].reply.message.encode(), MARKER_REMOVAL);
        assert_eq!(actor.encounter.target_life_q8, 512);
        assert_eq!(actor.encounter.target.unwrap().position, [10, 15]);
        assert_eq!(actor.actor_cue.as_ref().unwrap().state, CueState::Canceled);
        assert!(turn(&mut actor, 13, &[], a, b).is_empty());
    }

    #[test]
    fn authored_cue_orders_existing_owner_life_and_movement_before_cue_on_shared_deadline() {
        const LIVE_HIT: [u8; 9] = [0x0c, 1, 37, 0, 0, 0, 0x13, 0, 0x3f];
        let (mut actor, mut a, b) = cue_fixture(2, Some(timed_step()), None);
        let OwnerEncounterState::Pending(spec) = &mut actor.encounter.state else {
            unreachable!("fixture returns an unbound actor");
        };
        spec.actor_health = 4_u32.try_into().unwrap();
        actor.encounter.target.as_mut().unwrap().spec.strike_damage = 2_u32.try_into().unwrap();
        turn(&mut actor, 10, &[], a, b);
        // Supply all five possible actor records to one low-level viewer. The hosted
        // fixture checks the constrained prepared-room topology independently.
        a.marker_in_view = true;
        let due = frame_replies(
            &mut actor,
            12,
            &[strike(a.peer)],
            [Some(a), Some(b)],
            |_, _| true,
        );
        assert_eq!(
            delivery(&due),
            [
                (a.peer.connection, 0x1e, None),
                (a.peer.connection, 0x67, None),
                (a.peer.connection, 0xac, Some(RoomEdge::Enter(MARKER_ROOM))),
                (a.peer.connection, 0x9a, None),
                (a.peer.connection, 0x0c, None),
                (b.peer.connection, 0x67, None),
                (b.peer.connection, 0x99, None),
                (b.peer.connection, 0x0c, None),
            ]
        );
        assert_eq!(due[3].reply.message.encode(), QUEUED_POINT);
        assert_eq!(due[4].reply.message.encode(), LIVE_HIT);
        assert_eq!(due[6].reply.message.encode(), QUEUED_TARGET);
        assert_eq!(due[7].reply.message.encode(), LIVE_HIT);
        assert_eq!(actor.encounter.target_life_q8, 256);
        assert_eq!(actor.encounter.target.unwrap().position, [11, 15]);
        assert!(turn(&mut actor, 13, &[], a, b).is_empty());
        assert_eq!(
            turn(&mut actor, 14, &[strike(a.peer)], a, b),
            [
                (a.peer.connection, 0x69, None),
                (a.peer.connection, 0x0a, None),
                (b.peer.connection, 0x69, None),
                (b.peer.connection, 0x0a, None),
            ]
        );
        assert!(turn(&mut actor, 15, &[], a, b).is_empty());
    }

    #[test]
    fn timed_actor_moves_once_for_each_known_viewer_without_consuming_attack_rng() {
        let (mut actor, mut a, b) = timed_fixture(4, 42);
        a.placement.position = [10, 14];
        let viewers = [Some(a), Some(b)];
        let initial = frame_replies(&mut actor, 10, &[], viewers, |_, _| unreachable!());
        assert_eq!(
            delivery(&initial),
            [
                (a.peer.connection, 0xac, None),
                (a.peer.connection, 0x1e, None),
                (b.peer.connection, 0xac, None),
            ]
        );
        for reply in [&initial[0], &initial[2]] {
            let ServerMessage::AssignNpc(npc) = &reply.reply.message else {
                panic!("expected actor assignment");
            };
            assert_eq!((npc.unit_id, npc.x, npc.y), (37, 10, 15));
        }
        assert!(frame_replies(&mut actor, 11, &[], viewers, |_, _| unreachable!()).is_empty());
        let due = frame_replies(&mut actor, 12, &[], viewers, |room, destination| {
            assert_eq!(room, a.placement.room);
            assert_eq!(destination, [11, 15]);
            true
        });
        assert_eq!(
            delivery(&due),
            [
                (a.peer.connection, 0x67, None),
                (b.peer.connection, 0x67, None)
            ]
        );
        for reply in &due {
            assert_eq!(
                reply.reply.message.encode(),
                [0x67, 37, 0, 0, 0, 1, 11, 0, 15, 0, 1, 0, 7, 75, 0, 5]
            );
        }
        assert_eq!(actor.encounter.target_life_q8, 512);
        assert!(frame_replies(&mut actor, 13, &[], viewers, |_, _| unreachable!()).is_empty());

        // The new position is in range here. Seed 42 deals two points on its first
        // draw and one on its second. A move that consumed a draw would leave life.
        a.placement.position = [11, 14];
        assert_eq!(
            turn(&mut actor, 14, &[], a, b),
            [
                (a.peer.connection, 0x1d, None),
                (a.peer.connection, 0x0a, None),
                (b.peer.connection, 0x0a, None),
            ]
        );
        assert_eq!(actor.encounter.target_life_q8, 0);
    }

    #[test]
    fn timed_actor_orders_owner_damage_before_movement_and_uses_committed_position_for_defeat() {
        let (mut actor, mut a, b) = timed_fixture(2, 0);
        a.placement.position = [10, 14];
        let viewers = [Some(a), Some(b)];
        turn(&mut actor, 10, &[], a, b);
        let due = frame_replies(&mut actor, 12, &[], viewers, |_, _| true);
        assert_eq!(
            delivery(&due),
            [
                (a.peer.connection, 0x1e, None),
                (a.peer.connection, 0x67, None),
                (b.peer.connection, 0x67, None),
            ]
        );
        assert_eq!(actor.encounter.target_life_q8, 256);

        a.placement.position = [11, 14];
        let defeat = frame_replies(
            &mut actor,
            13,
            &[strike(a.peer)],
            [Some(a), Some(b)],
            |_, _| unreachable!(),
        );
        assert_eq!(
            delivery(&defeat),
            [
                (a.peer.connection, 0x69, None),
                (b.peer.connection, 0x69, None)
            ]
        );
        for reply in defeat {
            let ServerMessage::NpcState(npc) = reply.reply.message else {
                panic!("expected actor defeat");
            };
            assert_eq!((npc.unit_id, npc.x, npc.y), (37, 11, 15));
        }
    }

    fn patrol_fixture(first_action_delay: u64, life_q8: u16) -> (PairedEncounter, Viewer, Viewer) {
        let (mut actor, mut primary, mut secondary) =
            prepared_fixture(8, first_action_delay, 42, None, None);
        let OwnerEncounterState::Pending(mut spec) = actor.encounter.state else {
            unreachable!("patrol fixture starts before binding");
        };
        spec.initial_target_life_q8 = life_q8.try_into().unwrap();
        actor = PairedEncounter::new_with_patrol(
            actor.encounter.room,
            PreparedOwnerEncounter {
                spec,
                target: actor.encounter.target,
            },
            PreparedActorPatrolSpec {
                first_delay: 2_u64.try_into().unwrap(),
                period: 3_u64.try_into().unwrap(),
                seed: 18_446_744_069_414_584_322,
            },
            None,
        );
        primary.placement.position = [10, 14];
        secondary.placement.position = [11, 15];
        (actor, primary, secondary)
    }

    const PATROL_START: Seed = Seed::from_words(2, 0xffff_ffff);
    const PATROL_AFTER_BLOCK: Seed = Seed::from_words(0xd58d_2189, 1);
    const PATROL_AFTER_MOVE: Seed = Seed::from_words(0x626d_de6e, 0x5912_13ce);
    const PATROL_MOVE: [u8; 16] = [0x67, 37, 0, 0, 0, 1, 9, 0, 15, 0, 1, 0, 7, 75, 0, 5];

    #[test]
    fn authored_patrol_draws_once_per_due_label_and_reaches_exact_ready_peers() {
        for (origin, first_due, replacement) in [
            (10_u32, 2, false),
            (10, 2, true),
            (10, 10, false),
            (u32::MAX - 1, 10, false),
        ] {
            let (mut actor, primary, mut secondary) = patrol_fixture(64, 1024);
            let viewers = [Some(primary), Some(secondary)];
            let bind = frame_replies(&mut actor, origin, &[], viewers, |_, _| unreachable!());
            assert_eq!(
                delivery(&bind),
                [
                    (ConnectionId(1), 0xac, None),
                    (ConnectionId(1), 0x1e, None),
                    (ConnectionId(2), 0xac, None),
                ]
            );
            assert_eq!(actor.advertised, [Some(primary.peer), Some(secondary.peer)]);
            assert_eq!(actor.actor_patrol.as_ref().unwrap().seed, PATROL_START);
            assert!(
                frame_replies(&mut actor, origin.wrapping_add(1), &[], viewers, |_, _| {
                    unreachable!("patrol is not yet due")
                })
                .is_empty()
            );
            assert_eq!(actor.actor_patrol.as_ref().unwrap().seed, PATROL_START);

            let blocked_at = origin.wrapping_add(first_due);
            let calls = Cell::new(0);
            let blocked = frame_replies(&mut actor, blocked_at, &[], viewers, |room, position| {
                calls.set(calls.get() + 1);
                assert_eq!((room, position), (primary.placement.room, [10, 16]));
                false
            });
            assert!(blocked.is_empty());
            assert_eq!(calls.get(), 1);
            assert_eq!(
                actor.actor_patrol.as_ref().unwrap().seed,
                PATROL_AFTER_BLOCK
            );

            for age in 0..3 {
                let frame = blocked_at.wrapping_add(age);
                assert!(
                    frame_replies(&mut actor, frame, &[], viewers, |_, _| {
                        unreachable!("duplicate and intervening labels must not draw")
                    })
                    .is_empty()
                );
                assert_eq!(
                    actor.actor_patrol.as_ref().unwrap().seed,
                    PATROL_AFTER_BLOCK
                );
                assert_eq!(actor.encounter.target.unwrap().position, [10, 15]);
            }

            if replacement {
                secondary.peer.connection = ConnectionId(12);
            }
            let moved_at = blocked_at.wrapping_add(3);
            calls.set(0);
            let moved = frame_replies(
                &mut actor,
                moved_at,
                &[],
                [Some(primary), Some(secondary)],
                |room, position| {
                    calls.set(calls.get() + 1);
                    assert_eq!((room, position), (primary.placement.room, [9, 15]));
                    true
                },
            );
            assert_eq!(calls.get(), 1);
            assert_eq!(actor.actor_patrol.as_ref().unwrap().seed, PATROL_AFTER_MOVE);
            assert_eq!(actor.encounter.target.unwrap().position, [9, 15]);
            assert_eq!(actor.advertised, [Some(primary.peer), Some(secondary.peer)]);
            assert_eq!(
                delivery(&moved),
                if replacement {
                    [
                        (ConnectionId(1), 0x67, None),
                        (ConnectionId(12), 0xac, None),
                    ]
                } else {
                    [(ConnectionId(1), 0x67, None), (ConnectionId(2), 0x67, None)]
                }
            );
            assert_eq!(moved[0].reply.message.encode(), PATROL_MOVE);
            if replacement {
                assert_eq!(
                    moved[1].reply.message.encode(),
                    [0xac, 37, 0, 0, 0, 2, 0, 9, 0, 15, 0, 128, 14, 1]
                );
            } else {
                assert_eq!(moved[1].reply.message.encode(), PATROL_MOVE);
            }
            assert!(
                frame_replies(
                    &mut actor,
                    moved_at,
                    &[],
                    [Some(primary), Some(secondary)],
                    |_, _| unreachable!("duplicate successful label must not draw"),
                )
                .is_empty()
            );
            assert_eq!(actor.actor_patrol.as_ref().unwrap().seed, PATROL_AFTER_MOVE);
        }

        // The first patrol draw has already been consumed when the first attack
        // and the second patrol draw become due together at label 15.
        for with_patrol in [false, true] {
            let (mut actor, primary, secondary) = patrol_fixture(5, 1024);
            if !with_patrol {
                actor.actor_patrol = None;
            }
            let viewers = [Some(primary), Some(secondary)];
            frame_replies(&mut actor, 10, &[], viewers, |_, _| unreachable!());
            assert!(frame_replies(&mut actor, 12, &[], viewers, |_, _| false).is_empty());
            let due = frame_replies(&mut actor, 15, &[], viewers, |_, _| true);
            let mut expected = vec![(ConnectionId(1), vec![0x1e, 6, 0, 2], None)];
            if with_patrol {
                expected.extend(
                    [ConnectionId(1), ConnectionId(2)]
                        .map(|connection| (connection, PATROL_MOVE.to_vec(), None)),
                );
                assert_eq!(actor.actor_patrol.as_ref().unwrap().seed, PATROL_AFTER_MOVE);
            }
            assert_eq!(
                due.into_iter()
                    .map(|r| (r.reply.to, r.reply.message.encode(), r.edge))
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(actor.encounter.target_life_q8, 512);
        }
    }

    #[test]
    fn authored_patrol_respects_committed_loading_player_occupancy() {
        let (mut actor, primary, mut secondary) = patrol_fixture(64, 1024);
        secondary.placement.position = [10, 16];
        let placements = [Some(primary.placement), Some(secondary.placement)];
        let mut observe = |frame, viewer, expected_seed| {
            actor.begin_frame(frame, &[]).unwrap();
            let mut replies = Vec::new();
            actor.observe(
                [Some(primary), viewer],
                placements,
                None,
                |_, _| unreachable!("an occupied cell must not reach geometry"),
                &mut replies,
            );
            assert_eq!(actor.encounter.target.unwrap().position, [10, 15]);
            assert_eq!(actor.actor_patrol.as_ref().unwrap().seed, expected_seed);
            replies
        };
        let bind = observe(10, None, PATROL_START);
        assert_eq!(
            delivery(&bind),
            [(ConnectionId(1), 0xac, None), (ConnectionId(1), 0x1e, None)]
        );
        assert!(observe(12, None, PATROL_AFTER_BLOCK).is_empty());
        let ready = observe(13, Some(secondary), PATROL_AFTER_BLOCK);
        assert_eq!(
            delivery(&ready),
            [(
                ConnectionId(2),
                0xac,
                Some(RoomEdge::Enter(primary.placement.room))
            )]
        );
        assert_eq!(
            ready[0].reply.message.encode(),
            [0xac, 37, 0, 0, 0, 2, 0, 10, 0, 15, 0, 128, 14, 1]
        );
    }

    #[test]
    fn authored_patrol_retires_when_co_due_combat_ends_the_encounter() {
        for primary_strikes in [true, false] {
            let (mut actor, primary, secondary) = patrol_fixture(2, 512);
            let viewers = [Some(primary), Some(secondary)];
            frame_replies(&mut actor, 10, &[], viewers, |_, _| unreachable!());
            let strike = [strike(primary.peer)];
            let inputs = &strike[..usize::from(primary_strikes)];
            let due = frame_replies(&mut actor, 12, inputs, viewers, |_, _| {
                unreachable!("lethal combat must preempt patrol collision")
            });
            let expected = if primary_strikes {
                let defeat = vec![0x69, 37, 0, 0, 0, 9, 10, 0, 15, 0, 40, 0];
                vec![
                    (ConnectionId(1), defeat.clone(), None),
                    (ConnectionId(2), defeat, None),
                ]
            } else {
                let withdraw = vec![0x0a, 1, 37, 0, 0, 0];
                vec![
                    (ConnectionId(1), vec![0x1d, 6, 0], None),
                    (ConnectionId(1), withdraw.clone(), None),
                    (ConnectionId(2), withdraw, None),
                ]
            };
            assert_eq!(
                due.into_iter()
                    .map(|r| (r.reply.to, r.reply.message.encode(), r.edge))
                    .collect::<Vec<_>>(),
                expected
            );
            assert!(actor.actor_patrol.is_none());
            assert_eq!(actor.encounter.target.unwrap().position, [10, 15]);
            assert_eq!(actor.is_defeated(), primary_strikes);
            assert!(frame_replies(&mut actor, 15, &[], viewers, |_, _| unreachable!()).is_empty());
        }
    }

    #[test]
    fn timed_actor_discards_a_blocked_step_after_one_attempt() {
        let (mut actor, a, b) = timed_fixture(8, 0);
        let viewers = [Some(a), Some(b)];
        turn(&mut actor, 10, &[], a, b);
        let attempts = Cell::new(0);
        assert!(
            frame_replies(&mut actor, 12, &[], viewers, |room, destination| {
                assert_eq!(room, a.placement.room);
                assert_eq!(destination, [11, 15]);
                attempts.set(attempts.get() + 1);
                false
            })
            .is_empty()
        );
        assert_eq!(attempts.get(), 1);
        assert_eq!(actor.encounter.target.unwrap().position, [10, 15]);
        assert!(frame_replies(&mut actor, 13, &[], viewers, |_, _| unreachable!()).is_empty());
    }

    #[test]
    fn timed_actor_assigns_a_replacement_observer_at_the_committed_position() {
        let (mut actor, a, mut b) = timed_fixture(8, 0);
        turn(&mut actor, 10, &[], a, b);
        b.peer.connection = ConnectionId(12);
        let replies = frame_replies(&mut actor, 12, &[], [Some(a), Some(b)], |_, _| true);
        assert_eq!(
            delivery(&replies),
            [
                (a.peer.connection, 0x67, None),
                (b.peer.connection, 0xac, None)
            ]
        );
        let ServerMessage::AssignNpc(npc) = &replies[1].reply.message else {
            panic!("expected actor assignment");
        };
        assert_eq!((npc.unit_id, npc.x, npc.y), (37, 11, 15));
    }

    #[test]
    fn timed_actor_sends_no_move_to_unready_or_out_of_view_observers() {
        for observer_ready in [false, true] {
            let (mut actor, a, mut b) = timed_fixture(8, 0);
            turn(&mut actor, 10, &[], a, b);
            b.in_view = false;
            let viewers = [Some(a), observer_ready.then_some(b)];
            let due = frame_replies(&mut actor, 12, &[], viewers, |_, _| true);
            let mut expected = vec![(a.peer.connection, 0x67, None)];
            if observer_ready {
                expected.push((
                    b.peer.connection,
                    0x0a,
                    Some(RoomEdge::Exit(a.placement.room)),
                ));
            }
            assert_eq!(delivery(&due), expected);

            b.in_view = true;
            let later = frame_replies(
                &mut actor,
                13,
                &[],
                [Some(a), Some(b)],
                |_, _| unreachable!(),
            );
            assert_eq!(
                delivery(&later),
                [(
                    b.peer.connection,
                    0xac,
                    Some(RoomEdge::Enter(a.placement.room))
                )]
            );
            let ServerMessage::AssignNpc(npc) = &later[0].reply.message else {
                panic!("expected actor assignment");
            };
            assert_eq!((npc.unit_id, npc.x, npc.y), (37, 11, 15));
        }
    }

    #[test]
    fn timed_actor_lethal_input_preempts_the_due_move_for_both_viewers() {
        let (mut actor, mut a, b) = timed_fixture(2, 0);
        a.placement.position = [10, 14];
        let viewers = [Some(a), Some(b)];
        turn(&mut actor, 10, &[], a, b);
        let replies = frame_replies(&mut actor, 12, &[strike(a.peer)], viewers, |_, _| {
            unreachable!("lethal input must cancel the step before collision is checked")
        });
        assert_eq!(
            delivery(&replies),
            [
                (a.peer.connection, 0x69, None),
                (b.peer.connection, 0x69, None)
            ]
        );
        assert_eq!(actor.encounter.target.unwrap().position, [10, 15]);
        assert_eq!(actor.encounter.target_life_q8, 512);
        assert!(actor.actor_step.is_none());
        assert!(frame_replies(&mut actor, 13, &[], viewers, |_, _| unreachable!()).is_empty());
    }

    #[test]
    fn only_the_bound_primary_can_defeat_the_actor_before_the_due_action() {
        let (mut actor, a, b) = fixture(2);
        let x = a.peer.connection;
        let y = b.peer.connection;
        assert_eq!(
            turn(&mut actor, u32::MAX - 1, &[], a, b),
            [(x, 0xac, None), (x, 0x1e, None), (y, 0xac, None)]
        );
        assert!(turn(&mut actor, u32::MAX, &[strike(b.peer)], a, b).is_empty());
        assert_eq!(
            turn(&mut actor, 0, &[strike(a.peer)], a, b),
            [(x, 0x69, None), (y, 0x69, None)]
        );
        assert!(turn(&mut actor, 1, &[], a, b).is_empty());
        let mut later = b;
        later.peer.connection = ConnectionId(12);
        assert!(turn(&mut actor, 2, &[], a, later).is_empty());
        actor.retire(a.peer);
        assert!(turn(&mut actor, 3, &[], a, later).is_empty());
    }

    #[test]
    fn defeated_actor_viewport_exit_tags_removal_only_while_retained() {
        for owner_departed in [false, true] {
            let (mut actor, a, mut b) = fixture(2);
            let x = a.peer.connection;
            let y = b.peer.connection;
            assert_eq!(
                turn(&mut actor, 10, &[], a, b),
                [(x, 0xac, None), (x, 0x1e, None), (y, 0xac, None)]
            );
            assert_eq!(
                turn(&mut actor, 11, &[strike(a.peer)], a, b),
                [(x, 0x69, None), (y, 0x69, None)]
            );

            if owner_departed {
                actor.retire(a.peer);
            }
            b.in_view = false;
            let primary = (!owner_departed).then_some(a);
            let removal = frame_replies(
                &mut actor,
                12,
                &[],
                [primary, Some(b)],
                |_, _| unreachable!(),
            );
            let edge = (!owner_departed).then_some(RoomEdge::Exit(a.placement.room));
            assert_eq!(delivery(&removal), [(y, 0x0a, edge)]);
            assert_eq!(removal[0].reply.message.encode(), [0x0a, 1, 37, 0, 0, 0]);

            b.in_view = true;
            assert!(
                frame_replies(
                    &mut actor,
                    13,
                    &[],
                    [primary, Some(b)],
                    |_, _| unreachable!()
                )
                .is_empty()
            );
        }
    }

    #[test]
    fn live_stationary_actor_tags_viewport_edges_without_tagging_private_damage() {
        let (mut actor, a, mut b) = fixture(2);
        let x = a.peer.connection;
        let y = b.peer.connection;
        let room = a.placement.room;
        b.in_view = false;
        assert_eq!(
            turn(&mut actor, 10, &[], a, b),
            [(x, 0xac, None), (x, 0x1e, None)]
        );

        b.in_view = true;
        assert_eq!(
            turn(&mut actor, 11, &[], a, b),
            [(y, 0xac, Some(RoomEdge::Enter(room)))]
        );

        // The first scheduled action is nonlethal. Only the viewport withdrawal
        // is eligible to move beside a room delta.
        b.in_view = false;
        assert_eq!(
            turn(&mut actor, 12, &[], a, b),
            [(x, 0x1e, None), (y, 0x0a, Some(RoomEdge::Exit(room)))]
        );
    }

    #[test]
    fn a_rearm_error_withdraws_only_known_audiences_without_publishing_a_partial_action() {
        let (mut actor, a, b) = fixture(u64::MAX - 5);
        let x = a.peer.connection;
        let y = b.peer.connection;
        assert_eq!(
            turn(&mut actor, 1, &[], a, b),
            [(x, 0xac, None), (x, 0x1e, None), (y, 0xac, None)]
        );
        // The configured deadline and earliest rearm fit. This later due frame
        // does not; the core checks before changing its RNG or dealing damage.
        assert_eq!(
            turn(&mut actor, 8, &[], a, b),
            [(x, 0x0a, None), (y, 0x0a, None)]
        );
        assert_eq!(actor.encounter.target_life_q8, 512);
        assert!(turn(&mut actor, 9, &[], a, b).is_empty());
    }

    #[test]
    fn primary_room_exit_cancels_the_bound_generation_and_an_unseen_actor_needs_no_withdrawal() {
        let (mut actor, a, mut b) = fixture(2);
        let x = a.peer.connection;
        b.in_view = false;
        assert_eq!(
            turn(&mut actor, 10, &[], a, b),
            [(x, 0xac, None), (x, 0x1e, None)]
        );
        let mut away = a;
        away.placement.room.tile[0] += 1;
        assert_eq!(
            turn(&mut actor, 12, &[strike(a.peer)], away, b),
            [(x, 0x0a, None)]
        );
        let mut replacement = a;
        replacement.peer.connection = ConnectionId(21);
        actor.retire(a.peer);
        b.in_view = true;
        assert!(turn(&mut actor, 13, &[], replacement, b).is_empty());
    }
}
