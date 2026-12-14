use std::io;

/// Extends the host's ordered accepted frame labels across `u32` rollover.
/// Consecutive observations are separated by less than a full counter cycle.
#[derive(Default)]
pub(super) struct SharedFrame(Option<u64>);

impl SharedFrame {
    /// Returns one absolute frame for each new label.
    pub(super) fn observe(&mut self, frame: u32) -> io::Result<Option<u64>> {
        let absolute = match self.0 {
            None => u64::from(frame),
            Some(previous) => {
                let delta = frame.wrapping_sub(previous as u32);
                if delta == 0 {
                    return Ok(None);
                }
                previous
                    .checked_add(u64::from(delta))
                    .ok_or_else(|| io::Error::other("shared frame counter exhausted"))?
            }
        };
        self.0 = Some(absolute);
        Ok(Some(absolute))
    }
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU32, NonZeroU64};

    use crate::tick::TickGate;

    use super::{
        super::encounter::{Encounter, EncounterConfig},
        SharedFrame,
    };

    #[test]
    fn accepted_frames_cross_wrap_and_ignore_duplicate_labels() {
        let mut clock = SharedFrame::default();
        let mut gate = TickGate::default();
        let mut frame = u32::MAX - 2;
        let last_before_wrap = u64::from(u32::MAX);
        assert_eq!(clock.observe(frame).unwrap(), Some(last_before_wrap - 2));

        for (now, expected) in [
            (1, None),
            (40, None),
            (41, Some(last_before_wrap - 1)),
            (161, Some(last_before_wrap)),
            (161, Some(last_before_wrap + 1)),
            (161, None),
            (200, None),
            (201, Some(last_before_wrap + 2)),
        ] {
            let observed = if gate.poll(now) {
                frame = frame.wrapping_add(1);
                clock.observe(frame).unwrap()
            } else {
                None
            };
            assert_eq!(observed, expected, "wall sample {now}");
            assert_eq!(
                clock.observe(frame).unwrap(),
                None,
                "duplicate label {frame}"
            );
        }
    }

    #[test]
    fn skipped_labels_yield_one_quiet_callback_and_rearm_from_current_frame() {
        let mut clock = SharedFrame::default();
        let first = clock.observe(2).unwrap().unwrap();
        let mut encounter = Encounter::new(EncounterConfig {
            actor_position: [0, 0],
            target_position: [0, 0],
            actor_health: NonZeroU32::MIN,
            first_action_frame: first + 2,
            action_period: NonZeroU64::new(3).unwrap(),
            action_radius: 0,
            seed: 0,
        });
        for (label, damage) in [
            (3, None),
            (20, Some(1)),
            (21, None),
            (22, None),
            (23, Some(1)),
        ] {
            let frame = clock.observe(label).unwrap().unwrap();
            assert_eq!(frame, u64::from(label));
            assert_eq!(
                encounter.advance(frame, &[]).unwrap().damage_to_target,
                damage
            );
            assert_eq!(clock.observe(label).unwrap(), None);
        }
    }

    #[test]
    fn overflow_preserves_the_previous_accepted_frame() {
        let mut clock = SharedFrame(Some(u64::MAX - 2));
        assert!(clock.observe(0).is_err());
        assert_eq!(clock.observe(u32::MAX - 2).unwrap(), None);
        assert_eq!(clock.observe(u32::MAX - 1).unwrap(), Some(u64::MAX - 1));
        assert_eq!(clock.observe(u32::MAX).unwrap(), Some(u64::MAX));
        assert!(clock.observe(0).is_err());
        assert_eq!(clock.observe(u32::MAX).unwrap(), None);
    }
}
