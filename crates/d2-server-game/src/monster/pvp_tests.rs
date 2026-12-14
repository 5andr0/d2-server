//! Check experience multipliers and the rounding of 17% player damage scaling.

use crate::monster::defense::{MultiplierUnit, experience_multiplier_for};
use crate::monster::hit::apply_percent;

const PLAYER: MultiplierUnit = MultiplierUnit { player: true, merc: false, revive: false, boss: false, flag_bit7: false };
const MONSTER: MultiplierUnit = MultiplierUnit { player: false, merc: false, revive: false, boss: false, flag_bit7: false };
const MERC: MultiplierUnit = MultiplierUnit { merc: true, ..MONSTER };
const REVIVE: MultiplierUnit = MultiplierUnit { revive: true, ..MONSTER };
const BOSS: MultiplierUnit = MultiplierUnit { boss: true, ..MONSTER };
const BIT7: MultiplierUnit = MultiplierUnit { flag_bit7: true, ..MONSTER };

#[test]
fn the_experience_multiplier_follows_the_reference_branches() {
    let m = |a, d| experience_multiplier_for(Some(a), Some(d), false, Some(30));
    // No attacker, no defender or the same unit: 100.
    assert_eq!(experience_multiplier_for(None, Some(PLAYER), false, Some(30)), 100);
    assert_eq!(experience_multiplier_for(Some(PLAYER), None, false, Some(30)), 100);
    assert_eq!(experience_multiplier_for(Some(PLAYER), Some(PLAYER), true, Some(30)), 100);
    // A player defender: 0x11 against a player, a hireling or a revived monster, else 100.
    assert_eq!(m(PLAYER, PLAYER), 0x11);
    assert_eq!(m(MERC, PLAYER), 0x11);
    assert_eq!(m(REVIVE, PLAYER), 0x11);
    assert_eq!(m(MONSTER, PLAYER), 100);
    assert_eq!(m(BOSS, PLAYER), 100);
    // Hireling against hireling: 0x19.
    assert_eq!(m(MERC, MERC), 0x19);
    // Hireling damage against bosses defaults to 100% without a difficulty record.
    assert_eq!(m(MERC, BOSS), 30);
    assert_eq!(experience_multiplier_for(Some(MERC), Some(BOSS), false, None), 100);
    // MonStats flag byte 0 bit 7 against a revived unit: 0xC8 for a hireling, else 400.
    assert_eq!(m(BIT7, REVIVE), 400);
    assert_eq!(m(BIT7, MultiplierUnit { revive: true, merc: true, ..MONSTER }), 0xc8);
    // A player attacker against a monster, a monster against a monster: 100.
    assert_eq!(m(PLAYER, MONSTER), 100);
    assert_eq!(m(MONSTER, MONSTER), 100);
    assert_eq!(m(PLAYER, MERC), 100);
}

#[test]
fn player_damage_against_a_player_scales_to_seventeen_percent() {
    // Below 0x100000: value * 17 / 100.
    assert_eq!(apply_percent(1000 << 8, 0x11, 100), 43520);
    // Above 0x100000 divide by 100 before multiplying by 17 to avoid overflow.
    assert_eq!(apply_percent(0x20_0000, 0x11, 100), 356_507);
    assert_eq!(apply_percent(1, 0x11, 100), 0);
}
