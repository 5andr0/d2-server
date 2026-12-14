use std::{io, num::NonZeroU64};

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::shared_frame::SharedFrame;
use crate::multi_peer::Peer;

/// One replacement for the authored paired act's initial environment timer.
#[derive(Clone, Copy)]
pub(crate) struct PreparedActTransitionSpec {
    pub(crate) frame: NonZeroU64,
    pub(crate) cycle: i32,
    pub(crate) ticks: i32,
    pub(crate) eclipse: bool,
}

impl PreparedActTransitionSpec {
    pub(crate) fn validate(&self) -> io::Result<()> {
        validate_timer_fields(self.cycle, self.ticks, "prepared act transition")
    }
}

pub(super) fn validate_timer_fields(cycle: i32, ticks: i32, context: &str) -> io::Result<()> {
    // The receiver indexes six environment phases and rejects negative ticks.
    if !(0..=5).contains(&cycle) || ticks < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{context} requires a cycle from 0 to 5 and nonnegative ticks"),
        ));
    }
    Ok(())
}

pub(super) struct ActTimerTransition {
    current: s2c::ActTimer,
    pending: Option<(NonZeroU64, s2c::ActTimer)>,
    clock: SharedFrame,
    staged: [Option<(Peer, s2c::ActTimer)>; 2],
}

impl ActTimerTransition {
    pub(super) fn new(initial: s2c::ActTimer, spec: PreparedActTransitionSpec) -> Self {
        let next = s2c::ActTimer {
            index: spec.cycle,
            ticks: spec.ticks,
            eclipse: u8::from(spec.eclipse),
        };
        Self {
            pending: (initial != next).then_some((spec.frame, next)),
            current: initial,
            clock: SharedFrame::default(),
            staged: [None, None],
        }
    }

    pub(super) fn will_change(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn advance(&mut self, frame: u32) -> io::Result<()> {
        let Some(now) = self.clock.observe(frame)? else {
            return Ok(());
        };
        if let Some((_, next)) = self.pending.take_if(|(due, _)| now >= due.get()) {
            self.current = next;
        }
        Ok(())
    }

    pub(super) fn current(&self) -> &s2c::ActTimer {
        &self.current
    }

    pub(super) fn note_bootstrap(&mut self, seat: usize, peer: Peer, snapshot: s2c::ActTimer) {
        self.staged[seat] = Some((peer, snapshot));
    }

    /// The caller supplies only the exact written-ready generation.
    pub(super) fn ready_update(&mut self, seat: usize, peer: Peer) -> Option<ServerMessage> {
        let (loaded, snapshot) = self.staged[seat].as_mut()?;
        if *loaded != peer || *snapshot == self.current {
            return None;
        }
        snapshot.clone_from(&self.current);
        Some(ServerMessage::ActTimer(self.current.clone()))
    }

    pub(super) fn retire(&mut self, seat: usize, peer: Peer) {
        if self.staged[seat]
            .as_ref()
            .is_some_and(|(loaded, _)| *loaded == peer)
        {
            self.staged[seat] = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    const NEXT_WIRE: [u8; 10] = [0x53, 4, 0, 0, 0, 2, 1, 0, 0, 0];

    fn initial_timer() -> s2c::ActTimer {
        s2c::ActTimer {
            index: 3,
            ticks: 61,
            eclipse: 1,
        }
    }

    fn transition_at(frame: u64) -> PreparedActTransitionSpec {
        PreparedActTransitionSpec {
            frame: NonZeroU64::new(frame).unwrap(),
            cycle: 4,
            ticks: 258,
            eclipse: false,
        }
    }

    fn peer(seat: u16, connection: u64) -> Peer {
        Peer {
            identity: PeerIdentity(seat),
            connection: ConnectionId(connection),
        }
    }

    #[test]
    fn act_timer_transition_catches_up_a_pre_due_bootstrap_once() {
        let initial = initial_timer();
        let mut transition = ActTimerTransition::new(initial.clone(), transition_at(4));
        let old_join = peer(1, 40);
        let late_join = peer(2, 41);
        assert!(transition.will_change());
        transition.advance(1).unwrap();
        transition.advance(3).unwrap();
        assert_eq!(transition.current(), &initial);
        transition.note_bootstrap(0, old_join, transition.current().clone());
        assert!(transition.ready_update(0, old_join).is_none());

        // The schedule commits even though the fixture has no ready audience on D.
        transition.advance(4).unwrap();
        assert_eq!(
            ServerMessage::ActTimer(transition.current().clone()).encode(),
            NEXT_WIRE
        );
        transition.note_bootstrap(1, late_join, transition.current().clone());
        assert!(transition.ready_update(1, late_join).is_none());
        transition.advance(5).unwrap();
        assert_eq!(
            transition.ready_update(0, old_join).unwrap().encode(),
            NEXT_WIRE
        );
        assert!(transition.ready_update(0, old_join).is_none());
        assert!(transition.ready_update(1, late_join).is_none());
    }

    #[test]
    fn act_timer_transition_uses_exact_connection_generation() {
        let mut transition = ActTimerTransition::new(initial_timer(), transition_at(2));
        let retired = peer(1, 40);
        let current = peer(1, 43);
        transition.note_bootstrap(0, retired, transition.current().clone());
        transition.retire(0, retired);
        transition.note_bootstrap(0, current, transition.current().clone());
        transition.retire(0, retired);
        transition.advance(1).unwrap();
        transition.advance(2).unwrap();
        assert!(transition.ready_update(0, retired).is_none());
        assert_eq!(
            transition.ready_update(0, current).unwrap().encode(),
            NEXT_WIRE
        );
        transition.retire(0, current);
        assert!(transition.ready_update(0, current).is_none());
    }

    #[test]
    fn act_timer_transition_remains_silent_when_its_values_are_equal() {
        let initial = initial_timer();
        let mut transition = ActTimerTransition::new(
            initial.clone(),
            PreparedActTransitionSpec {
                cycle: initial.index,
                ticks: initial.ticks,
                eclipse: true,
                ..transition_at(2)
            },
        );
        let recipient = peer(1, 40);
        transition.note_bootstrap(0, recipient, initial.clone());
        assert!(!transition.will_change());
        for frame in [1, 2, 2, 5] {
            transition.advance(frame).unwrap();
            assert_eq!(transition.current(), &initial);
            assert!(transition.ready_update(0, recipient).is_none());
        }
    }

    #[test]
    fn act_timer_transition_accepts_skipped_wrapping_labels_without_replay() {
        let initial = initial_timer();
        let mut transition =
            ActTimerTransition::new(initial.clone(), transition_at(u64::from(u32::MAX) + 2));
        let recipient = peer(2, 41);
        transition.note_bootstrap(1, recipient, initial.clone());
        for frame in [u32::MAX - 1, u32::MAX, 0, 0] {
            transition.advance(frame).unwrap();
            assert_eq!(transition.current(), &initial);
        }
        transition.advance(2).unwrap();
        assert_eq!(
            transition.ready_update(1, recipient).unwrap().encode(),
            NEXT_WIRE
        );
        transition.advance(2).unwrap();
        assert!(transition.ready_update(1, recipient).is_none());
    }
}
