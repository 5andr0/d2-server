//! Player death checks for counts, party rewards and incoming commands.
//!
//! Use the shared death check for living player counts and party splits. Command eligibility also
//! depends on the player's current mode.

use crate::in_game_dispatch::{Gate, gate};

use super::State;
use super::combat::pmode;
use super::combat::summon::check_for_mode_zero_death;
use crate::monster::ai::{UNIT_PLAYER, UnitId};

/// Whether the unit is alive according to its death flag and mode.
pub(crate) fn unit_alive(st: &State, unit: UnitId) -> bool {
    !check_for_mode_zero_death(st, unit)
}

/// Departed players retain their unit slots but lose the client link. Connected players
/// still count between rooms. Player bodies never contribute, regardless of mode.
pub(crate) fn count_living_players(st: &State) -> i32 {
    const STATE_PLAYERBODY: u32 = 7;
    st.units.iter()
        .filter(|u| u.kind == UNIT_PLAYER && u.client.is_some() && !u.state(STATE_PLAYERBODY))
        .filter(|u| unit_alive(st, u.id))
        .count() as i32
}

/// Always allow 0x14, 0x15, 0x3C, 0x43 and 0x66. Resurrection (0x41) requires Dead mode. Suppress
/// other known commands during uninterruptible actions, Death or Dead, returning success without
/// dispatch. Leave unknown IDs to their own handlers.
pub(crate) fn packet_passes(id: u8, mode: u32, uninterruptable: bool) -> bool {
    match gate(id) {
        None | Some(Gate::Always) => true,
        Some(Gate::Dead) => mode == pmode::DEAD,
        Some(Gate::Interruptible) => !uninterruptable && !matches!(mode, pmode::DEATH | pmode::DEAD),
    }
}
