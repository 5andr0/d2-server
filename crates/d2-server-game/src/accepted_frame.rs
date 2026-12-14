//! One world update after the host has admitted and numbered a frame.
//!
//! Both drivers run game-wide timers after room population and before client updates. The
//! optional Lua tick is disabled.

use crate::{
    room_population::{ActiveRoom, LoadedAct, PopulationStep, populate_dirty_acts},
    room_retirement::{IdleRoomWorld, retire_idle_rooms},
    unit_timers::{
        DelayedUnitTimers, TimerEdits, TimerError, UnitTimer,
        mixed::{UnitTimerEdits, UnitTimerQueue},
    },
};

/// Caller-owned operations in the order they can occur in an accepted frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameEffect {
    UpdateActEnvironments,
    UpdatePerformanceMetrics,
    /// Update client state, including clients still waiting on room readiness.
    /// The host owns packet dispatch and the load-complete writer receipt.
    UpdateClients,
    ProcessUnitUpdateFlags,
    FreePendingRoomDeletes,
    ProcessQuestTimers,
    /// Visit the five act slots in order and free unused levels in loaded acts.
    FreeLoadedLevels,
    /// Visit all five act slots in order, sweeping active then inactive items in each.
    SweepGroundItems,
}

/// Authoritative state for one game. All parts refer to the same live rooms,
/// unit handles and delayed timer queue across calls. Effects finish
/// synchronously so later phases see their mutations.
pub trait AcceptedFrameWorld: IdleRoomWorld {
    type Act;
    type Action;

    fn apply(&mut self, frame: i32, effect: FrameEffect);

    /// Split the loaded acts (in act-slot order) from the state that applies
    /// population effects. Room list membership is fixed during this pass.
    fn population_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut [LoadedAct<Self::Act, Self::Room>],
        impl FnMut(&Self::Act, &ActiveRoom<Self::Room>, PopulationStep),
    );

    /// Split the game-wide queue from the state that consumes its due actions.
    /// Use the supplied edits to cancel successors or arm future deadlines.
    fn delayed_timer_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut DelayedUnitTimers<Self::Unit, Self::Action>,
        impl FnMut(&mut TimerEdits<'_, Self::Unit, Self::Action>, UnitTimer<Self::Unit, Self::Action>),
    );
}

/// An authored world with one live queue for recurring and delayed unit timers.
pub trait MixedAcceptedFrameWorld: IdleRoomWorld {
    type Act;
    type Action;

    fn apply(&mut self, frame: i32, effect: FrameEffect);

    /// Expose loaded acts in slot order and their synchronous population effects.
    fn population_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut [LoadedAct<Self::Act, Self::Room>],
        impl FnMut(&Self::Act, &ActiveRoom<Self::Room>, PopulationStep),
    );

    /// Split the queue from the live world state used by its callbacks. Resolve
    /// `None` to the family default and `Some(action)` to the selected action.
    /// Use the supplied edits for registrations and cancellations during dispatch.
    fn mixed_timer_parts(
        &mut self,
        frame: i32,
    ) -> (
        &mut UnitTimerQueue<Self::Unit, Self::Action>,
        impl FnMut(
            &mut UnitTimerEdits<'_, Self::Unit, Self::Action>,
            &UnitTimer<Self::Unit, Option<Self::Action>>,
        ),
    );
}

/// Pass the existing host's post-increment `u32` label as `i32` exactly once
/// per admitted world frame, including frames with a pending client. The
/// caller owns frame admission and outbound dispatch on their separate clocks.
///
/// A label with a negative signed remainder modulo 64 fails at delayed timer
/// dispatch. Earlier world effects stand and later phases do not run. Treat
/// this as terminal for the frame sequence. Replaying would repeat effects.
pub fn run_accepted_frame<W: AcceptedFrameWorld>(
    frame: i32,
    world: &mut W,
) -> Result<(), TimerError>
where
    W::Unit: PartialEq,
{
    run_frame(
        frame,
        world,
        W::apply,
        |world, frame| {
            let (acts, apply) = world.population_parts(frame);
            populate_dirty_acts(acts, apply);
        },
        |world, frame| {
            let (queue, invoke) = world.delayed_timer_parts(frame);
            queue.dispatch(frame, invoke)
        },
    )
}

/// Run one admitted frame with recurring and delayed timers. Each family
/// runs its recurring callbacks before its due FIFO. Clients observe their
/// completed effects in the same frame. Frame labels and partial effects on
/// timer errors follow [`run_accepted_frame`].
pub fn run_mixed_accepted_frame<W: MixedAcceptedFrameWorld>(
    frame: i32,
    world: &mut W,
) -> Result<(), TimerError>
where
    W::Unit: PartialEq,
{
    run_frame(
        frame,
        world,
        W::apply,
        |world, frame| {
            let (acts, apply) = world.population_parts(frame);
            populate_dirty_acts(acts, apply);
        },
        |world, frame| {
            let (queue, invoke) = world.mixed_timer_parts(frame);
            queue.dispatch(frame, invoke)
        },
    )
}

fn run_frame<W: IdleRoomWorld>(
    frame: i32,
    world: &mut W,
    apply: impl Fn(&mut W, i32, FrameEffect),
    populate: impl FnOnce(&mut W, i32),
    dispatch_timers: impl FnOnce(&mut W, i32) -> Result<(), TimerError>,
) -> Result<(), TimerError> {
    apply(world, frame, FrameEffect::UpdateActEnvironments);
    apply(world, frame, FrameEffect::UpdatePerformanceMetrics);
    populate(world, frame);
    dispatch_timers(world, frame)?;
    apply(world, frame, FrameEffect::UpdateClients);
    apply(world, frame, FrameEffect::ProcessUnitUpdateFlags);
    apply(world, frame, FrameEffect::FreePendingRoomDeletes);

    if frame % 20 == 0 {
        apply(world, frame, FrameEffect::ProcessQuestTimers);
    }
    retire_idle_rooms(frame as u32, world);
    if frame % 11 == 0 {
        apply(world, frame, FrameEffect::FreeLoadedLevels);
    }
    if frame % 1500 == 0 {
        apply(world, frame, FrameEffect::SweepGroundItems);
    }
    Ok(())
}
