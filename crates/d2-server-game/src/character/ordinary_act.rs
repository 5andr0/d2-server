//! Scalar bootstrap metadata for the local Act I protocol path.

use std::num::NonZeroU32;

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::levels::StartingTown;
use crate::seed::streams::{FORCED_SEED_SENTINEL, GameRng, HostClock, UnitType};

/// The hosted game's seed owner for the ordinary local Act I path. One instance lives
/// for the configured local game, across sequential connections.
pub(super) struct ActOneBootstrap {
    rng: GameRng,
    /// New-character creation has already linked this owner.
    linked: bool,
}

impl ActOneBootstrap {
    pub(super) fn new() -> Self {
        // Seed from the clock. The dedicated host supplies no forced seed and ignores admission
        // credentials and saved map seeds.
        Self::from_rng(GameRng::create(FORCED_SEED_SENTINEL, &mut HostClock))
    }

    fn from_rng(rng: GameRng) -> Self {
        Self { rng, linked: false }
    }

    /// Reserve a player GUID and draw once from the game stream on admission.
    pub(super) fn link_owner(&mut self, _unit_id: NonZeroU32) {
        if std::mem::take(&mut self.linked) {
            return;
        }
        let player = self.rng.create_unit(UnitType::Player);
        self.rng.link_player(player.guid);
    }

    /// Link a new player before starter items draw from the same stream. A later
    /// [`Self::link_owner`] must skip this draw.
    pub(super) fn link_new_character(&mut self) -> &mut GameRng {
        let player = self.rng.create_unit(UnitType::Player);
        self.rng.link_player(player.guid);
        self.linked = true;
        &mut self.rng
    }

    #[cfg(test)]
    pub(super) fn rng(&self) -> &GameRng {
        &self.rng
    }

    pub(super) fn packets(&self, town: StartingTown) -> [ServerMessage; 2] {
        [
            // LoadAct carries the map seed and its object fork.
            ServerMessage::LoadAct(s2c::LoadAct {
                act: town.act,
                town_area: town.level_id,
                game_seed: self.rng.map_seed(),
                object_seed: self.rng.object_seed(),
            }),
            // Without a running world clock, every connection receives the initial Act I timer.
            ServerMessage::ActTimer(s2c::ActTimer {
                index: 2,
                ticks: 0,
                eclipse: 0,
            }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoClock;

    impl crate::seed::streams::CreationClock for NoClock {
        fn performance_counter_low(&mut self) -> u32 {
            unreachable!("forced branch")
        }
        fn time32(&mut self) -> u32 {
            unreachable!("forced branch")
        }
        fn tick_count(&mut self) -> u32 {
            unreachable!("forced branch")
        }
    }

    #[test]
    fn game_seed_owner_encodes_map_and_object_words_in_protocol_order() {
        let town = StartingTown {
            act: 0,
            level_id: 1,
            waypoint: None,
            preset: None,
        };
        // With a forced seed, the object field uses the second creation fork.
        let cases = [
            (
                0x5566_7788,
                [0x03, 0, 0x88, 0x77, 0x66, 0x55, 1, 0, 0xd4, 0xf3, 0xee, 0x11],
            ),
            (
                0xffff_fffe,
                [0x03, 0, 0xfe, 0xff, 0xff, 0xff, 1, 0, 0x14, 0xc2, 0x26, 0x66],
            ),
        ];
        for (forced, expected) in cases {
            let act = ActOneBootstrap::from_rng(GameRng::create(forced, &mut NoClock));
            let [load, _] = act.packets(town);
            assert_eq!(load.encode(), expected);
        }
    }

    #[test]
    fn owner_link_consumes_one_game_draw_and_keeps_the_wire_words() {
        let mut act = ActOneBootstrap::from_rng(GameRng::create(1, &mut NoClock));
        assert_eq!(act.rng().game().words(), (0xB6AA_B839, 0x10B1_BFE6));
        act.link_owner(NonZeroU32::new(1).unwrap());
        assert_eq!(act.rng().game().words(), (0xBFC7_93C3, 0x4C30_5F9E));
        assert_eq!(act.rng().guid_counter(UnitType::Player), 1);
        // A later owner continues the same generation's stream.
        act.link_owner(NonZeroU32::new(2).unwrap());
        assert_eq!(act.rng().guid_counter(UnitType::Player), 2);
        assert_eq!(act.rng().map_seed(), 1);
        assert_eq!(act.rng().object_seed(), 0x2F2E_D81B);
    }
}
