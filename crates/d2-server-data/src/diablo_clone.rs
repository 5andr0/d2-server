//! The Diablo Clone event of one game: idle, armed (the next superunique that spawns in the
//! game becomes the clone) and spawned. Every act of a game shares one state, so only one
//! clone appears however many acts are loaded.

use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const IDLE: u8 = 0;
const ARMED: u8 = 1;
const SPAWNED: u8 = 2;

/// Where the event of a game stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneState {
    Idle,
    Armed,
    Spawned,
}

/// The event state the acts of one game share.
#[derive(Clone, Debug, Default)]
pub struct DiabloClone(Arc<AtomicU8>);

impl DiabloClone {
    pub fn state(&self) -> CloneState {
        match self.0.load(Ordering::Acquire) {
            IDLE => CloneState::Idle,
            ARMED => CloneState::Armed,
            _ => CloneState::Spawned,
        }
    }

    /// Arms an idle event. False when the event was already armed or spawned.
    pub fn arm(&self) -> bool {
        self.0.compare_exchange(IDLE, ARMED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Claims the armed event for one spawn. True once per game.
    pub fn claim_spawn(&self) -> bool {
        self.0.compare_exchange(ARMED, SPAWNED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Gives an armed event back when the claimed spawn found no place.
    pub fn release_spawn(&self) {
        let _ = self.0.compare_exchange(SPAWNED, ARMED, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Whether `other` is the same game state.
    pub fn same_game(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diablo_clone_arms_once_and_spawns_once_across_shares() {
        let game = DiabloClone::default();
        let act2 = game.clone();
        assert_eq!(game.state(), CloneState::Idle);
        assert!(!act2.claim_spawn(), "an idle event spawns nothing");
        assert!(game.arm());
        assert!(!act2.arm(), "armed once per game");
        assert!(act2.claim_spawn());
        assert!(!game.claim_spawn(), "one clone per game");
        act2.release_spawn();
        assert_eq!(game.state(), CloneState::Armed);
        assert!(game.claim_spawn());
        assert_eq!(act2.state(), CloneState::Spawned);
        assert!(!game.arm(), "a spawned event stays spawned");
        assert!(game.same_game(&act2) && !game.same_game(&DiabloClone::default()));
    }
}
