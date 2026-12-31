//! Returns the memory of closed games to the system.
//!
//! glibc keeps freed pages in the arena of the thread that allocated them. Each world is built and run on threads of
//! its own, so without a trim an idle host keeps the peak of every game it ever ran.

use std::{
    thread,
    time::{Duration, Instant},
};

/// Lets a closed game's threads end, and games that close together share one trim.
const AFTER_CLOSE: Duration = Duration::from_secs(3);
/// While games run: act builds leave free pages too.
const WHILE_LIVE: Duration = Duration::from_secs(60);

/// When the free heap goes back to the system. An idle host does not trim again, so its swapped pages stay out.
pub(crate) struct TrimClock {
    games: usize,
    due: Option<Instant>,
}

impl TrimClock {
    /// The first trim drops what the start left behind.
    pub(crate) fn start(now: Instant) -> Self {
        Self { games: 0, due: Some(now + AFTER_CLOSE) }
    }

    /// Whether a trim is due now that `games` games are live.
    pub(crate) fn is_due(&mut self, games: usize, now: Instant) -> bool {
        if games < self.games {
            let soon = now + AFTER_CLOSE;
            self.due = Some(self.due.map_or(soon, |due| due.min(soon)));
        } else if games > 0 {
            self.due.get_or_insert(now + WHILE_LIVE);
        }
        self.games = games;
        let due = self.due.is_some_and(|due| now >= due);
        if due {
            self.due = (games > 0).then(|| now + WHILE_LIVE);
        }
        due
    }
}

/// Trims on a thread of its own, because a large trim takes longer than a frame. A host that cannot start one skips it.
pub(crate) fn trim_in_background() {
    if cfg!(all(target_os = "linux", target_env = "gnu")) {
        let _ = thread::Builder::new().name("d2-memory-trim".into()).spawn(trim);
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
fn trim() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    // SAFETY: glibc's own thread-safe function; it only releases pages that hold no allocation.
    unsafe { malloc_trim(0) };
}

/// Other C libraries and Windows return free pages on their own terms.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_after_the_start_after_a_close_and_while_games_run_but_not_when_idle() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut clock = TrimClock::start(start);
        assert!(!clock.is_due(0, at(2)));
        assert!(clock.is_due(0, at(3)));
        assert!(!clock.is_due(0, at(9_000)), "an idle host leaves its heap alone");

        assert!(!clock.is_due(2, at(10_000)));
        assert!(!clock.is_due(2, at(10_059)));
        assert!(clock.is_due(2, at(10_060)));
        assert!(!clock.is_due(1, at(10_070)));
        assert!(!clock.is_due(0, at(10_072)), "a second close does not put the trim off");
        assert!(clock.is_due(0, at(10_073)));
        assert!(!clock.is_due(0, at(20_000)));
    }
}
