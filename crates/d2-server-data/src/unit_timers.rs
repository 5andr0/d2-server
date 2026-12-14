//! One-shot unit timers with absolute game-frame labels. See [`mixed`] for
//! dispatch that also includes recurring timers.
//!
//! Dispatch matches the full frame number even when deadlines share a
//! bucket. Skipping a frame leaves its timers pending until cancellation
//! or another visit to that exact frame.

use std::collections::{BTreeMap, VecDeque, btree_map::Entry};

pub mod mixed;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimerFamily {
    Missile,
    Player,
    Monster,
    Object,
    Item,
}

const DISPATCH_ORDER: [TimerFamily; 5] = [
    TimerFamily::Missile,
    TimerFamily::Player,
    TimerFamily::Monster,
    TimerFamily::Object,
    TimerFamily::Item,
];

/// The caller supplies its unit identity and its action for dispatch.
#[derive(Debug)]
pub struct UnitTimer<K, C> {
    pub family: TimerFamily,
    pub unit: K,
    pub kind: u8,
    pub arg1: i32,
    pub arg2: i32,
    pub callback: C,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimerError {
    /// Timer kinds must be in `0..=14`.
    InvalidKind,
    /// A request for -1 selects the recurring timer path.
    RecurringRequest,
    /// The next frame would exceed `i32::MAX`.
    FrameOverflow,
    /// The deadline yields a negative bucket index.
    InvalidBucket,
}

fn check_bucket(frame: i32) -> Result<(), TimerError> {
    // Use signed remainder so negative multiples of 64 still select bucket zero.
    if frame % 64 < 0 {
        Err(TimerError::InvalidBucket)
    } else {
        Ok(())
    }
}

pub struct DelayedUnitTimers<K, C> {
    families: [BTreeMap<i32, VecDeque<UnitTimer<K, C>>>; DISPATCH_ORDER.len()],
}

impl<K, C> Default for DelayedUnitTimers<K, C> {
    fn default() -> Self {
        Self {
            families: Default::default(),
        }
    }
}

impl<K: PartialEq, C> DelayedUnitTimers<K, C> {
    /// Append to the effective deadline's FIFO and return that deadline.
    /// Current and past requests advance by one signed game frame.
    pub fn schedule(
        &mut self,
        now: i32,
        requested: i32,
        timer: UnitTimer<K, C>,
    ) -> Result<i32, TimerError> {
        if timer.kind >= 15 {
            return Err(TimerError::InvalidKind);
        }
        if requested == -1 {
            return Err(TimerError::RecurringRequest);
        }
        let due = if requested <= now {
            now.checked_add(1).ok_or(TimerError::FrameOverflow)?
        } else {
            requested
        };
        check_bucket(due)?;
        self.families[timer.family as usize]
            .entry(due)
            .or_default()
            .push_back(timer);
        Ok(due)
    }

    /// Remove matching pending timers for one unit. Zero matches every arg1.
    pub fn cancel(&mut self, family: TimerFamily, unit: &K, kind: u8, arg1: i32) {
        self.families[family as usize].retain(|_, pending| {
            pending.retain(|timer| {
                &timer.unit != unit || timer.kind != kind || (arg1 != 0 && timer.arg1 != arg1)
            });
            !pending.is_empty()
        });
    }

    /// Return the earliest positive deadline for this unit and timer kind,
    /// or zero if none matches.
    pub fn pending_frame(&self, family: TimerFamily, unit: &K, kind: u8) -> i32 {
        self.families[family as usize]
            .iter()
            .find(|(due, pending)| {
                **due > 0 && pending.iter().any(|timer| &timer.unit == unit && timer.kind == kind)
            })
            .map_or(0, |(due, _)| *due)
    }

    fn pop_due(&mut self, family: TimerFamily, frame: i32) -> Option<UnitTimer<K, C>> {
        let Entry::Occupied(mut bucket) = self.families[family as usize].entry(frame) else {
            return None;
        };
        let pending = bucket.get_mut();
        let timer = pending.pop_front();
        if pending.is_empty() {
            bucket.remove();
        }
        timer
    }

    /// Invoke each due action once. A callback can cancel a pending successor
    /// or arm a new deadline against this same frame before dispatch continues.
    pub fn dispatch(
        &mut self,
        frame: i32,
        mut invoke: impl FnMut(&mut TimerEdits<'_, K, C>, UnitTimer<K, C>),
    ) -> Result<(), TimerError> {
        check_bucket(frame)?;
        let mut edits = TimerEdits { queue: self, frame };
        for family in DISPATCH_ORDER {
            while let Some(timer) = edits.queue.pop_due(family, frame) {
                invoke(&mut edits, timer);
            }
        }
        Ok(())
    }
}

/// Queue operations available to the callback during its family's pass.
pub struct TimerEdits<'a, K, C> {
    queue: &'a mut DelayedUnitTimers<K, C>,
    frame: i32,
}

impl<K: PartialEq, C> TimerEdits<'_, K, C> {
    pub fn pending_frame(&self, family: TimerFamily, unit: &K, kind: u8) -> i32 {
        self.queue.pending_frame(family, unit, kind)
    }

    pub fn schedule(&mut self, requested: i32, timer: UnitTimer<K, C>) -> Result<i32, TimerError> {
        self.queue.schedule(self.frame, requested, timer)
    }

    pub fn cancel(&mut self, family: TimerFamily, unit: &K, kind: u8, arg1: i32) {
        self.queue.cancel(family, unit, kind, arg1);
    }
}
