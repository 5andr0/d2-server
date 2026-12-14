use std::collections::VecDeque;

/// Delayed work owned by one unit and driven by the caller's accepted frames.
/// Dropping the unit drops all of its outstanding deadlines.
#[derive(Debug)]
pub(super) struct UnitTimers<Action> {
    pending: VecDeque<(u64, Action)>,
}

impl<Action: PartialEq> UnitTimers<Action> {
    pub(super) fn new() -> Self {
        Self {
            pending: VecDeque::new(),
        }
    }

    pub(super) fn schedule(&mut self, deadline: u64, action: Action) {
        let index = self
            .pending
            .partition_point(|(scheduled, _)| *scheduled <= deadline);
        self.pending.insert(index, (deadline, action));
    }

    pub(super) fn next_deadline(&self) -> Option<u64> {
        self.pending.front().map(|(deadline, _)| *deadline)
    }

    /// Take one due action so its callback can cancel later work before the next take.
    pub(super) fn pop_due(&mut self, frame: u64) -> Option<Action> {
        if self.next_deadline()? > frame {
            return None;
        }
        self.pending.pop_front().map(|(_, action)| action)
    }

    pub(super) fn cancel(&mut self, action: &Action) {
        self.pending.retain(|(_, pending)| pending != action);
    }
}

#[cfg(test)]
mod tests {
    use super::UnitTimers;

    #[test]
    fn callback_cancels_same_frame_successor_and_later_match() {
        let mut timers = UnitTimers::new();
        timers.schedule(14, "withdraw");
        timers.schedule(11, "renew");
        timers.schedule(11, "withdraw");
        timers.schedule(11, "first remaining");
        timers.schedule(11, "second remaining");
        timers.schedule(14, "later remaining");

        assert_eq!(timers.pop_due(10), None);
        assert_eq!(timers.pop_due(11), Some("renew"));
        timers.cancel(&"withdraw");
        assert_eq!(timers.pop_due(11), Some("first remaining"));
        assert_eq!(timers.pop_due(11), Some("second remaining"));
        assert_eq!(timers.pop_due(11), None);
        assert_eq!(timers.pop_due(13), None);
        assert_eq!(timers.pop_due(14), Some("later remaining"));
        assert_eq!(timers.next_deadline(), None);
    }
}
