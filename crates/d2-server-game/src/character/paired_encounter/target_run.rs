use super::{PairedEncounter, RoomIdentity, RoomPlacement, ServerMessage, UNIT_MONSTER};
use crate::character::{PairedCharacterAdmission, PairedEncounter as EncounterKind};
use crate::unit_timers::{TimerError, TimerFamily, UnitTimer, mixed::UnitTimerQueue};
use d2_gs::d2gs_messages::s2c;
use std::{cmp::Ordering, io, num::NonZeroU32};

impl PairedCharacterAdmission {
    pub(crate) fn configure_actor_target_run(&mut self, delay: NonZeroU32) -> io::Result<()> {
        let Some(EncounterKind::OwnerBound(actor)) = &mut self.shared_encounter else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target run requires an owner-bound actor",
            ));
        };
        if actor.actor_cue.is_none() || actor.actor_step.is_some() || actor.actor_patrol.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target run requires a cue marker and excludes step and patrol",
            ));
        }
        if actor.target_run.is_some()
            || actor.bound.is_some()
            || self.slots.iter().any(|slot| slot.player.is_some())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target run must be configured once before admission",
            ));
        }
        if let Some(limit) = &mut self.room_visibility_limit {
            // Reserve a motion record even when the independent cue also fires.
            let transition_record = usize::from(
                self.act_timer
                    .as_ref()
                    .is_some_and(|timer| timer.will_change()),
            );
            let rooms = self
                .owner_rooms
                .as_ref()
                .expect("prepared owner-bound rooms");
            let available = limit.checked_sub(1 + transition_record).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "target run exceeds the paired reply budget",
                )
            })?;
            rooms[0]
                .prepared
                .topology
                .validate_visibility_delta_limit(available)?;
            *limit -= 1;
        }
        actor.target_run = Some(Box::new(TargetRun {
            delay,
            timers: UnitTimerQueue::default(),
        }));
        Ok(())
    }
}

pub(super) struct TargetRun {
    delay: NonZeroU32,
    timers: UnitTimerQueue<NonZeroU32, ()>,
}

impl TargetRun {
    fn dispatch(
        &mut self,
        frame: i32,
        elapsed: u64,
        actor: NonZeroU32,
    ) -> Result<bool, TimerError> {
        if elapsed == 0 {
            let deadline = frame
                .checked_add_unsigned(self.delay.get())
                .ok_or(TimerError::FrameOverflow)?;
            // -1 has recurring semantics and cannot name this one-shot.
            if deadline == -1 {
                return Err(TimerError::RecurringRequest);
            }
            self.timers.schedule(
                frame,
                deadline,
                UnitTimer {
                    family: TimerFamily::Monster,
                    unit: actor,
                    kind: 2,
                    arg1: 0,
                    arg2: 0,
                    callback: None,
                },
            )?;
        }
        let mut due = false;
        self.timers.dispatch(frame, |_, timer| {
            due = timer.unit == actor;
        })?;
        Ok(due)
    }
}

/// Both projections describe one committed subtile step. The target form carries
/// the position at the start of the step, the coordinate form its endpoint.
pub(super) struct RunMotion {
    origin: [u16; 2],
    marker: NonZeroU32,
    point: s2c::NpcMove,
}

impl RunMotion {
    pub(super) fn packet(&self, marker_known: bool) -> ServerMessage {
        let path = &self.point;
        if marker_known {
            let [x, y] = self.origin;
            ServerMessage::NpcMoveToTarget(s2c::NpcMoveToTarget {
                unit_id: path.unit_id,
                message: 0x18,
                x,
                y,
                target_type: UNIT_MONSTER,
                target_id: self.marker.get(),
                life: path.life,
                hit_class: path.hit_class,
                path_type: path.path_type,
                velocity: path.velocity,
                max_distance: path.max_distance,
            })
        } else {
            ServerMessage::NpcMove(path.clone())
        }
    }
}

impl PairedEncounter {
    pub(super) fn advance_target_run(
        &mut self,
        now: u64,
        elapsed: u64,
        placements: [Option<RoomPlacement>; 2],
        can_step: impl Fn(RoomIdentity, [u16; 2]) -> bool,
    ) -> Option<RunMotion> {
        let run = self.target_run.as_mut()?;
        let target = self.encounter.target.expect("configured paired target");
        if elapsed > u64::from(run.delay.get()) {
            // A skipped label cannot be replayed after the host clock wraps.
            self.target_run = None;
            return None;
        }
        match run.dispatch(now as i32, elapsed, target.spec.unit_id) {
            Ok(false) => return None,
            Err(error) => {
                eprintln!("paired authored target run canceled: {error:?}");
                self.target_run = None;
                return None;
            }
            Ok(true) => self.target_run = None,
        }
        let cue = self.actor_cue.as_ref().filter(|cue| cue.marker_live(now))?;
        let marker = cue.config.marker;
        let marker_id = cue.config.marker_unit_id;
        let origin = target.position;
        // An authored one-subtile path toward the marker; diagonal movement
        // requires both adjoining geometry cells to be traversable.
        let destination = std::array::from_fn(|i| match origin[i].cmp(&marker.position[i]) {
            Ordering::Less => origin[i] + 1,
            Ordering::Greater => origin[i] - 1,
            Ordering::Equal => origin[i],
        });
        let room = self.encounter.room;
        let occupied =
            |placement: RoomPlacement| placement.room == room && placement.position == destination;
        if destination == origin
            || occupied(marker)
            || placements.into_iter().flatten().any(occupied)
            || !can_step(room, destination)
        {
            return None;
        }
        if destination[0] != origin[0]
            && destination[1] != origin[1]
            && !(can_step(room, [destination[0], origin[1]])
                && can_step(room, [origin[0], destination[1]]))
        {
            return None;
        }
        // This commits both the active combat position and the later assignment
        // position. Reuse its resolved actor, endpoint and single-step fields.
        let ServerMessage::NpcMove(step) = self.encounter.commit_actor_step(destination)? else {
            return None;
        };
        Some(RunMotion {
            origin,
            marker: marker_id,
            // These Run parameters belong to the authored path.
            point: s2c::NpcMove {
                message: 0x17,
                path_type: 13,
                velocity: 36,
                ..step
            },
        })
    }
}
