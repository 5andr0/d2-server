//! Recurring and exact-frame unit timers in one family-ordered dispatch.
//!
//! The caller supplies stable unit identities, dispatches `None` through the
//! family's default action, and interprets `Some(C)` as a custom action.
//! One call to `dispatch` represents one visit from an admitted game frame.

use super::{DISPATCH_ORDER, DelayedUnitTimers, TimerError, TimerFamily, UnitTimer, check_bucket};
use std::sync::Arc;

pub struct UnitTimerQueue<K, C> {
    // Oldest to newest. A family starts its recurring pass at the newest entry.
    recurring: [Vec<Arc<UnitTimer<K, Option<C>>>>; DISPATCH_ORDER.len()],
    delayed: DelayedUnitTimers<K, Option<C>>,
}

impl<K, C> Default for UnitTimerQueue<K, C> {
    fn default() -> Self {
        Self {
            recurring: Default::default(),
            delayed: Default::default(),
        }
    }
}

impl<K: PartialEq, C> UnitTimerQueue<K, C> {
    /// An exact request for -1 arms the family default and returns -1.
    /// Other requests follow the signed deadline rules of [`DelayedUnitTimers`].
    pub fn schedule(
        &mut self,
        now: i32,
        requested: i32,
        timer: UnitTimer<K, Option<C>>,
    ) -> Result<i32, TimerError> {
        if requested == -1 {
            // A recurring request through this path always uses the family default.
            self.trigger(UnitTimer {
                callback: None,
                ..timer
            })?;
            Ok(-1)
        } else {
            self.delayed.schedule(now, requested, timer)
        }
    }

    /// Prepend a recurring registration, preserving the callback selection.
    /// It first runs when dispatch next enters this family's recurring pass.
    pub fn trigger(&mut self, timer: UnitTimer<K, Option<C>>) -> Result<(), TimerError> {
        if timer.kind >= 15 {
            return Err(TimerError::InvalidKind);
        }
        self.recurring[timer.family as usize].push(Arc::new(timer));
        Ok(())
    }

    /// Only delayed timers count here. Recurring entries carry frame -1.
    pub fn pending_frame(&self, family: TimerFamily, unit: &K, kind: u8) -> i32 {
        self.delayed.pending_frame(family, unit, kind)
    }

    /// Cancel all matching occurrences in both queues. Zero matches every arg1.
    pub fn cancel(&mut self, family: TimerFamily, unit: &K, kind: u8, arg1: i32) {
        self.cancel_at_cursor(family, unit, kind, arg1, 0);
    }

    /// Inspect live delayed registrations in exact-deadline order, then FIFO order.
    pub fn pending_delayed(
        &self,
        family: TimerFamily,
    ) -> impl Iterator<Item = (i32, &UnitTimer<K, Option<C>>)> {
        self.delayed.families[family as usize]
            .iter()
            .flat_map(|(&deadline, bucket)| bucket.iter().map(move |timer| (deadline, timer)))
    }

    /// Free all registrations owned by a unit outside timer dispatch.
    pub fn remove_unit(&mut self, family: TimerFamily, unit: &K) {
        self.recurring[family as usize].retain(|timer| &timer.unit != unit);
        self.delayed.families[family as usize].retain(|_, pending| {
            pending.retain(|timer| &timer.unit != unit);
            !pending.is_empty()
        });
    }

    // Unvisited entries form the oldest prefix. Deleting any of them moves
    // the boundary left once, including when several successive entries match.
    fn cancel_at_cursor(
        &mut self,
        family: TimerFamily,
        unit: &K,
        kind: u8,
        arg1: i32,
        unvisited: usize,
    ) -> usize {
        self.delayed.cancel(family, unit, kind, arg1);
        let mut next = unvisited;
        let mut index = 0;
        self.recurring[family as usize].retain(|timer| {
            let matches =
                &timer.unit == unit && timer.kind == kind && (arg1 == 0 || timer.arg1 == arg1);
            if matches && index < unvisited {
                next -= 1;
            }
            index += 1;
            !matches
        });
        next
    }

    /// Visit each family's recurring head first, then its due FIFO. A new
    /// head becomes visible when dispatch next starts that family's pass.
    pub fn dispatch(
        &mut self,
        frame: i32,
        invoke: impl FnMut(&mut UnitTimerEdits<'_, K, C>, &UnitTimer<K, Option<C>>),
    ) -> Result<(), TimerError> {
        self.dispatch_families(frame, &DISPATCH_ORDER, invoke)
    }

    /// Visit one family's recurring pass for `frame`.
    pub fn dispatch_recurring(
        &mut self,
        frame: i32,
        family: TimerFamily,
        mut invoke: impl FnMut(&mut UnitTimerEdits<'_, K, C>, &UnitTimer<K, Option<C>>),
    ) -> Result<(), TimerError> {
        check_bucket(frame)?;
        let unvisited = self.recurring[family as usize].len();
        let mut edits = UnitTimerEdits {
            queue: self,
            frame,
            family,
            unvisited,
            active: None,
        };
        while edits.unvisited > 0 {
            edits.unvisited -= 1;
            // This occurrence stays alive through its callback even if an
            // edit cancels it and registers an identical timer in its place.
            let timer = Arc::clone(&edits.queue.recurring[family as usize][edits.unvisited]);
            invoke(&mut edits, &timer);
        }
        Ok(())
    }

    /// Pop the next delayed timer due at `frame` for `family`.
    pub fn pop_delayed(
        &mut self,
        frame: i32,
        family: TimerFamily,
    ) -> Result<Option<UnitTimer<K, Option<C>>>, TimerError> {
        check_bucket(frame)?;
        Ok(self.delayed.pop_due(family, frame))
    }

    /// Run one popped delayed timer with callback-scoped queue edits.
    pub fn with_delayed_edits(
        &mut self,
        frame: i32,
        timer: &UnitTimer<K, Option<C>>,
        invoke: impl FnOnce(&mut UnitTimerEdits<'_, K, C>),
    ) {
        let mut edits = UnitTimerEdits {
            queue: self,
            frame,
            family: timer.family,
            unvisited: 0,
            active: Some((&timer.unit, timer.kind)),
        };
        invoke(&mut edits);
    }

    /// Visit only the listed families in the given order. Separate calls let the host
    /// run other work between timer families.
    pub fn dispatch_families(
        &mut self,
        frame: i32,
        families: &[TimerFamily],
        mut invoke: impl FnMut(&mut UnitTimerEdits<'_, K, C>, &UnitTimer<K, Option<C>>),
    ) -> Result<(), TimerError> {
        check_bucket(frame)?;
        for &family in families {
            self.dispatch_recurring(frame, family, &mut invoke)?;
            while let Some(timer) = self.delayed.pop_due(family, frame) {
                self.with_delayed_edits(frame, &timer, |edits| invoke(edits, &timer));
            }
        }
        Ok(())
    }
}

/// Callback-scoped edits to the live mixed queue at the current game frame.
pub struct UnitTimerEdits<'a, K, C> {
    queue: &'a mut UnitTimerQueue<K, C>,
    frame: i32,
    family: TimerFamily,
    unvisited: usize,
    active: Option<(&'a K, u8)>,
}

impl<K: PartialEq, C> UnitTimerEdits<'_, K, C> {
    pub fn frame(&self) -> i32 {
        self.frame
    }

    pub fn pending_frame(&self, family: TimerFamily, unit: &K, kind: u8) -> i32 {
        // A delayed timer stays on its unit until the callback returns, even
        // when the callback cancels its own kind. Recurring timers have no deadline.
        let next = self.queue.pending_frame(family, unit, kind);
        if family == self.family && self.active == Some((unit, kind))
            && self.frame > 0 && (next == 0 || self.frame < next)
        {
            self.frame
        } else {
            next
        }
    }

    pub fn schedule(
        &mut self,
        requested: i32,
        timer: UnitTimer<K, Option<C>>,
    ) -> Result<i32, TimerError> {
        self.queue.schedule(self.frame, requested, timer)
    }

    pub fn trigger(&mut self, timer: UnitTimer<K, Option<C>>) -> Result<(), TimerError> {
        self.queue.trigger(timer)
    }

    /// Cancel delayed calls to one custom handler without touching the kind's default action.
    pub fn cancel_delayed_callback(&mut self, family: TimerFamily, unit: &K, kind: u8, callback: &C)
    where
        C: PartialEq,
    {
        self.queue.delayed.families[family as usize].retain(|_, pending| {
            pending.retain(|timer| {
                &timer.unit != unit || timer.kind != kind || timer.callback.as_ref() != Some(callback)
            });
            !pending.is_empty()
        });
    }

    pub fn cancel(&mut self, family: TimerFamily, unit: &K, kind: u8, arg1: i32) {
        if family == self.family {
            self.unvisited = self
                .queue
                .cancel_at_cursor(family, unit, kind, arg1, self.unvisited);
        } else {
            self.queue.cancel(family, unit, kind, arg1);
        }
    }
}
