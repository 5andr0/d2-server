//! Shared timer clock for [`super::Quests`] and the egress frame model.
//!
//! Every 20 frames the tick advances. At tick -1, each deadline `d` becomes `-1 - d`. A timer fires
//! only if its unsigned deadline is strictly below the tick. A true callback result removes it,
//! otherwise it runs again at `tick + timeout`. New timers go at the head. [`super::Quests`] defers
//! additions made during a pass to keep iteration stable.

/// Deadline and repeat interval for one quest timer.
pub trait ClockTimer: Copy {
    /// Tick after which the timer becomes due.
    fn deadline(&self) -> u32;
    fn set_deadline(&mut self, deadline: u32);
    /// Delay used when rearming the timer.
    fn timeout(&self) -> u32;
}

/// A timer list with its callbacks.
pub trait QuestClock {
    type Timer: ClockTimer;
    type Error;
    /// Current quest tick.
    fn tick(&self) -> u32;
    fn set_tick(&mut self, tick: u32);
    /// Timers in execution order, head first.
    fn timers(&mut self) -> &mut Vec<Self::Timer>;
    /// Run the callback and remove the timer on `Ok(true)`.
    fn fire(&mut self, timer: Self::Timer) -> Result<bool, Self::Error>;
}

/// Compute the wrapping deadline from the insertion tick.
pub fn deadline(tick: u32, timeout: u32) -> u32 {
    tick.wrapping_add(timeout)
}

/// Advance the clock and run due timers.
pub fn process<C: QuestClock>(clock: &mut C) -> Result<(), C::Error> {
    let tick = clock.tick().wrapping_add(1);
    clock.set_tick(tick);
    if tick == u32::MAX {
        for timer in clock.timers().iter_mut() {
            let remapped = u32::MAX.wrapping_sub(timer.deadline());
            timer.set_deadline(remapped);
        }
    }
    let mut at = 0;
    while let Some(&timer) = clock.timers().get(at) {
        if timer.deadline() < clock.tick() {
            if clock.fire(timer)? {
                clock.timers().remove(at);
                continue;
            }
            let rearmed = timer.timeout().wrapping_add(clock.tick());
            clock.timers()[at].set_deadline(rearmed);
        }
        at += 1;
    }
    Ok(())
}
