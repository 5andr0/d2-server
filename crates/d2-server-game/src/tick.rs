use std::{
    collections::BTreeMap,
    env, io,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// Frame period for the dedicated host's 25 Hz scheduler.
pub const FRAME_MILLIS: u32 = 40;

const TIME_SCALE_ENV: &str = "D2_SERVER_TIME_SCALE";
const MAX_TIME_SCALE: u32 = 60;
const MIN_POLL_MICROS: u64 = 150;

/// Configured virtual clock speed multiplier (`1` = real-time 25 Hz).
pub fn time_scale() -> u32 {
    static SCALE: OnceLock<u32> = OnceLock::new();
    *SCALE.get_or_init(|| {
        env::var(TIME_SCALE_ENV)
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map(|n| n.clamp(1, MAX_TIME_SCALE))
            .unwrap_or(1)
    })
}

/// Elapsed virtual milliseconds from `started` at `scale`, using microsecond precision so
/// scaled frames advance smoothly without 1 ms staircase jumps.
pub fn scaled_elapsed_millis(started: Instant, scale: u32) -> u64 {
    if scale <= 1 {
        return started.elapsed().as_millis() as u64;
    }
    ((started.elapsed().as_micros().saturating_mul(u128::from(scale))) / 1_000) as u64
}

/// Poll sleep interval scaled for the virtual clock rate, floored to avoid busy-spinning.
pub fn scaled_poll_sleep(base: Duration, scale: u32) -> Duration {
    if scale <= 1 {
        return base;
    }
    let micros = (base.as_micros() as u64 / u64::from(scale)).max(MIN_POLL_MICROS);
    Duration::from_micros(micros)
}

const CLOCK_MASK: u32 = 0x7fff_ffff;

/// Admit at most one frame per poll using the low 31 clock bits.
///
/// The high bit is discarded before subtraction. The masked clock drops to zero
/// at `0x8000_0000` and at `u32` wrap. A nonzero anchor stays in place until the
/// masked time reaches the anchor plus one frame. If that threshold exceeds the
/// maximum masked value, the gate remains closed indefinitely.
#[derive(Default)]
pub struct TickGate {
    last_update_tick: u32,
}

impl TickGate {
    /// Samples elapsed milliseconds and returns whether one frame is due.
    /// A late poll can leave at most one frame due for the next poll.
    pub fn poll(&mut self, elapsed_millis: u32) -> bool {
        let update_tick = elapsed_millis & CLOCK_MASK;
        if self.last_update_tick == 0 {
            self.last_update_tick = update_tick;
        }

        let elapsed = update_tick.wrapping_sub(self.last_update_tick);
        if (elapsed as i32) < FRAME_MILLIS as i32 {
            return false;
        }

        let retained_millis = elapsed.wrapping_sub(FRAME_MILLIS).min(FRAME_MILLIS);
        self.last_update_tick = update_tick.wrapping_sub(retained_millis);
        true
    }
}

/// Delayed events on the frame owner's logical clock.
pub(crate) struct FrameEvents<E> {
    frame: u64,
    pending: BTreeMap<u64, Vec<E>>,
}

impl<E> FrameEvents<E> {
    pub(crate) fn new(frame: u64) -> Self {
        Self {
            frame,
            pending: BTreeMap::new(),
        }
    }

    /// Current or past deadlines are eligible on the next frame.
    fn schedule_at(&mut self, deadline: u64, event: E) -> io::Result<()> {
        let earliest = self.frame_after(1)?;
        self.pending
            .entry(deadline.max(earliest))
            .or_default()
            .push(event);
        Ok(())
    }

    pub(crate) fn schedule_after(&mut self, frames: u64, event: E) -> io::Result<()> {
        let deadline = self.frame_after(frames)?;
        self.schedule_at(deadline, event)
    }

    /// Advance one admitted frame and move its events out in insertion order.
    pub(crate) fn advance(&mut self) -> io::Result<(u64, Vec<E>)> {
        self.frame = self.frame_after(1)?;
        Ok((
            self.frame,
            self.pending.remove(&self.frame).unwrap_or_default(),
        ))
    }

    fn frame_after(&self, frames: u64) -> io::Result<u64> {
        self.frame
            .checked_add(frames)
            .ok_or_else(|| io::Error::other("logical frame counter exhausted"))
    }
}

/// Normal queued output runs after a due simulation frame, on the unmasked clock.
#[derive(Default)]
pub(crate) struct NormalDispatchGate {
    last_dispatch_tick: u32,
}

impl NormalDispatchGate {
    /// An eligible pass consumes its window even when there is no queued output.
    pub(crate) fn poll(&mut self, now: u32) -> bool {
        if now.wrapping_sub(self.last_dispatch_tick) < FRAME_MILLIS {
            return false;
        }
        self.last_dispatch_tick = now;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CLOCK_MASK, FRAME_MILLIS, FrameEvents, MIN_POLL_MICROS, NormalDispatchGate, TickGate,
        scaled_poll_sleep,
    };
    use std::time::Duration;

    #[test]
    fn scaled_poll_sleep_divides_and_floors() {
        let base = Duration::from_millis(4);
        assert_eq!(scaled_poll_sleep(base, 1), base);
        assert_eq!(scaled_poll_sleep(base, 4), Duration::from_millis(1));
        assert_eq!(scaled_poll_sleep(base, 10), Duration::from_micros(400));
        assert_eq!(scaled_poll_sleep(base, 60), Duration::from_micros(MIN_POLL_MICROS));
    }

    #[test]
    fn delayed_events_keep_insertion_order_across_legacy_frame_wrap() {
        let wrap = u64::from(u32::MAX);
        let mut events = FrameEvents::new(wrap - 1);
        events.schedule_at(wrap, "first").unwrap();
        events.schedule_at(wrap + 64, "later").unwrap();
        events.schedule_at(wrap, "second").unwrap();
        events.schedule_at(wrap + 1, "already queued").unwrap();

        let (frame, batch) = events.advance().unwrap();
        assert_eq!((frame, batch.as_slice()), (wrap, &["first", "second"][..]));
        for event in batch {
            match event {
                "first" => {
                    events.schedule_at(frame, event).unwrap();
                    events.schedule_at(frame - 1, "past deadline").unwrap();
                }
                "second" => events.schedule_at(frame + 1, event).unwrap(),
                _ => unreachable!(),
            }
        }

        let (frame, batch) = events.advance().unwrap();
        assert_eq!(frame, wrap + 1);
        assert_eq!(frame as u32, 0);
        assert_eq!(
            batch,
            ["already queued", "first", "past deadline", "second"]
        );
        for expected in wrap + 2..wrap + 64 {
            assert_eq!(events.advance().unwrap(), (expected, Vec::new()));
        }
        assert_eq!(events.advance().unwrap(), (wrap + 64, vec!["later"]));
    }

    #[test]
    fn delayed_event_deadlines_cannot_overflow() {
        let mut events = FrameEvents::new(u64::MAX - 1);
        assert!(events.schedule_after(2, "overflow").is_err());
        events.schedule_after(0, "last frame").unwrap();
        assert_eq!(events.advance().unwrap(), (u64::MAX, vec!["last frame"]));
        assert!(events.schedule_at(0, "no next frame").is_err());
        assert!(events.advance().is_err());
    }

    #[test]
    fn normal_dispatch_stamps_empty_due_pass_and_holds_at_39() {
        let mut simulation = TickGate::default();
        let mut dispatch = NormalDispatchGate::default();
        assert!(!simulation.poll(1));
        for (now, dispatch_due) in [(120, true), (159, false), (160, true)] {
            assert!(simulation.poll(now + 1));
            assert_eq!(dispatch.poll(now), dispatch_due);
        }
        assert!(!dispatch.poll(160));
    }

    #[test]
    fn normal_dispatch_uses_an_unmasked_wrapping_stamp() {
        for start in [0x7fff_fff0_u32, 0xffff_fff0] {
            let mut dispatch = NormalDispatchGate::default();
            assert!(dispatch.poll(start));
            assert!(!dispatch.poll(start.wrapping_add(39)));
            assert!(dispatch.poll(start.wrapping_add(40)));
        }
    }

    #[test]
    fn first_nonzero_sample_starts_the_clock() {
        let mut gate = TickGate::default();
        assert!(!gate.poll(0));
        assert!(!gate.poll(CLOCK_MASK + 1));
        assert!(!gate.poll(40));
        assert!(!gate.poll(79));
        assert!(gate.poll(80));
        assert!(!gate.poll(80));
    }

    #[test]
    fn partial_frame_carries_forward() {
        let mut gate = TickGate::default();
        assert!(!gate.poll(100));
        assert!(gate.poll(161));
        assert!(!gate.poll(179));
        assert!(gate.poll(180));
    }

    #[test]
    fn late_poll_retains_at_most_one_frame() {
        for late_time in [180, 1_000] {
            let mut gate = TickGate::default();
            assert!(!gate.poll(100));
            assert!(gate.poll(late_time));
            assert!(gate.poll(late_time));
            assert!(!gate.poll(late_time));
            assert!(!gate.poll(late_time + 39));
            assert!(gate.poll(late_time + 40));
        }
    }

    #[test]
    fn crossovers_wait_until_the_masked_clock_catches_up() {
        for crossover in [0_u32, CLOCK_MASK + 1] {
            let mut gate = TickGate::default();
            let anchor = crossover.wrapping_sub(101);
            assert!(!gate.poll(anchor));
            assert!(!gate.poll(anchor + 39));
            assert!(!gate.poll(crossover));
            assert!(!gate.poll(crossover + 40));

            let next_anchor = anchor.wrapping_add(CLOCK_MASK + 1);
            assert!(!gate.poll(next_anchor + 39));
            assert!(gate.poll(next_anchor + 40));
        }
    }

    #[test]
    fn anchor_near_mask_maximum_can_never_reach_the_next_frame() {
        let mut gate = TickGate::default();
        let anchor = CLOCK_MASK - (FRAME_MILLIS - 1);
        assert!(!gate.poll(anchor - FRAME_MILLIS));
        assert!(gate.poll(anchor));
        assert!(!gate.poll(CLOCK_MASK));
        assert!(!gate.poll(CLOCK_MASK + 1));
        assert!(!gate.poll(u32::MAX));
        assert!(!gate.poll(0));
    }
}
