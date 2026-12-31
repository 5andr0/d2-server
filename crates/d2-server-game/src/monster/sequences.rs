//! Player skill sequences by weapon animation class. Each row selects a mode, frame, direction
//! and event. All rows use sequence field zero.

/// Six-byte row with a 16-bit sequence and four single-byte fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SeqRow {
    pub(crate) mode: u8,
    pub(crate) frame: u8,
    pub(crate) dir: u8,
    pub(crate) event: u8,
}

/// Sequence rows and their playback duration in frames.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SeqTable {
    pub(crate) rows: &'static [SeqRow],
    pub(crate) counter1: i32,
    pub(crate) counter2: i32,
}

const fn r(mode: u8, frame: u8, event: u8) -> SeqRow {
    SeqRow { mode, frame, dir: 0, event }
}

/// Jab, hand to hand (13 rows): Attack1 frames 0-12, the attack event on row 8.
const JAB_HTH: [SeqRow; 13] = [
    r(7, 0, 0), r(7, 1, 0), r(7, 2, 0), r(7, 3, 0), r(7, 4, 0), r(7, 5, 0), r(7, 6, 0),
    r(7, 7, 0), r(7, 8, 1), r(7, 9, 0), r(7, 10, 0), r(7, 11, 0), r(7, 12, 0),
];

/// Jab, one-handed thrust (18 rows): three thrusts, attack events on rows 3, 9 and 15, sound
/// events (3) on rows 1, 7 and 13.
const JAB_1HT: [SeqRow; 18] = [
    r(7, 5, 0), r(7, 6, 3), r(7, 8, 0), r(7, 9, 1), r(7, 10, 0), r(7, 11, 0), r(7, 13, 0),
    r(8, 6, 3), r(8, 8, 0), r(8, 9, 1), r(7, 10, 0), r(7, 11, 0), r(7, 13, 0),
    r(8, 6, 3), r(8, 8, 0), r(8, 9, 1), r(8, 10, 0), r(8, 13, 0),
];

/// Jab, two-handed thrust (21 rows): attack events on rows 3, 10 and 17, sound events on rows
/// 1, 8 and 15.
const JAB_2HT: [SeqRow; 21] = [
    r(7, 2, 0), r(7, 7, 3), r(7, 9, 0), r(7, 10, 1), r(7, 12, 0), r(7, 13, 0), r(7, 15, 0),
    r(8, 4, 0), r(8, 6, 3), r(8, 9, 0), r(8, 10, 1), r(7, 12, 0), r(7, 13, 0), r(7, 15, 0),
    r(8, 4, 0), r(8, 6, 3), r(8, 9, 0), r(8, 10, 1), r(8, 11, 0), r(8, 13, 0), r(8, 15, 0),
];

/// Impale (8) reuses Jab for unarmed attacks. One- and two-handed thrusts hold the early Attack1
/// frames and hit on rows 13 of 21 and 15 of 24 respectively. Other weapons have no sequence.
const IMPALE_1HT: [SeqRow; 21] = [
    r(7, 0, 0), r(7, 1, 0), r(7, 1, 0), r(7, 1, 0), r(7, 2, 0), r(7, 2, 0), r(7, 2, 0), r(7, 3, 0), r(7, 3, 0),
    r(7, 4, 0), r(7, 4, 0), r(7, 5, 0), r(7, 6, 0), r(7, 7, 1), r(7, 8, 0), r(7, 9, 0), r(7, 10, 0), r(7, 11, 0),
    r(7, 12, 0), r(7, 13, 0), r(7, 14, 0),
];
const IMPALE_2HT: [SeqRow; 24] = [
    r(7, 0, 0), r(7, 1, 0), r(7, 1, 0), r(7, 1, 0), r(7, 2, 0), r(7, 2, 0), r(7, 2, 0), r(7, 3, 0), r(7, 3, 0),
    r(7, 4, 0), r(7, 4, 0), r(7, 5, 0), r(7, 6, 0), r(7, 7, 0), r(7, 8, 0), r(7, 9, 1), r(7, 10, 0), r(7, 11, 0),
    r(7, 12, 0), r(7, 13, 0), r(7, 14, 0), r(7, 15, 0), r(7, 16, 0), r(7, 17, 0),
];

/// Whirlwind (`seqnum` 10, 8 rows, every weapon index but bow and crossbow): Attack1 frames
/// 0-6 with frame 3 repeated, attack events on rows 3 and 7.
const WHIRLWIND: [SeqRow; 8] = [r(7, 0, 0), r(7, 1, 0), r(7, 2, 0), r(7, 3, 1), r(7, 3, 0), r(7, 4, 0), r(7, 5, 0), r(7, 6, 1)];

/// Double Swing and Frenzy (`seqnum` 11, 17 rows, every weapon index): Attack1 then Special3
/// (15, the second-hand swing), attack events on rows 4 and 9.
const DOUBLE_SWING: [SeqRow; 17] = [
    r(7, 1, 0), r(7, 2, 0), r(7, 4, 0), r(7, 6, 0), r(7, 7, 1), r(7, 9, 0), r(7, 11, 0), r(7, 13, 0), r(7, 14, 0),
    r(15, 2, 1), r(15, 4, 0), r(15, 5, 0), r(15, 6, 0), r(15, 8, 0), r(15, 9, 0), r(15, 10, 0), r(15, 11, 0),
];

/// Leap (`seqnum` 13, 15 rows, every weapon index): Special1 (13) frames 0-14, events on rows
/// 5, 11 and 14.
const LEAP: [SeqRow; 15] = [
    r(13, 0, 0), r(13, 1, 0), r(13, 2, 0), r(13, 3, 0), r(13, 4, 0), r(13, 5, 1), r(13, 6, 0), r(13, 7, 0),
    r(13, 8, 0), r(13, 9, 0), r(13, 10, 0), r(13, 11, 1), r(13, 12, 0), r(13, 13, 0), r(13, 14, 1),
];

/// Leap Attack (`seqnum` 14): Special1 frames 0-14 (events on rows 5 and 11), then the weapon's
/// Attack1 tail. Hand to hand and the dual classes 22 rows, one-handed (thrust or swing) 25,
/// two-handed thrust and staff 28, two-handed swing 27; bow and crossbow null.
const LEAP_ATTACK_HTH: [SeqRow; 22] = [
    r(13, 0, 0), r(13, 1, 0), r(13, 2, 0), r(13, 3, 0), r(13, 4, 0), r(13, 5, 1), r(13, 6, 0), r(13, 7, 0),
    r(13, 8, 0), r(13, 9, 0), r(13, 10, 0), r(13, 11, 1), r(13, 12, 0), r(13, 13, 0), r(13, 14, 0),
    r(7, 5, 0), r(7, 6, 1), r(7, 7, 0), r(7, 8, 0), r(7, 9, 0), r(7, 10, 0), r(7, 11, 0),
];
const LEAP_ATTACK_1H: [SeqRow; 25] = [
    r(13, 0, 0), r(13, 1, 0), r(13, 2, 0), r(13, 3, 0), r(13, 4, 0), r(13, 5, 1), r(13, 6, 0), r(13, 7, 0),
    r(13, 8, 0), r(13, 9, 0), r(13, 10, 0), r(13, 11, 1), r(13, 12, 0), r(13, 13, 0), r(13, 14, 0),
    r(7, 6, 0), r(7, 7, 1), r(7, 8, 0), r(7, 9, 0), r(7, 10, 0), r(7, 11, 0), r(7, 12, 0), r(7, 13, 0), r(7, 14, 0), r(7, 15, 0),
];
const LEAP_ATTACK_2HT: [SeqRow; 28] = [
    r(13, 0, 0), r(13, 1, 0), r(13, 2, 0), r(13, 3, 0), r(13, 4, 0), r(13, 5, 1), r(13, 6, 0), r(13, 7, 0),
    r(13, 8, 0), r(13, 9, 0), r(13, 10, 0), r(13, 11, 1), r(13, 12, 0), r(13, 13, 0), r(13, 14, 0),
    r(7, 6, 0), r(7, 7, 0), r(7, 8, 0), r(7, 9, 1), r(7, 10, 0), r(7, 11, 0), r(7, 12, 0), r(7, 13, 0), r(7, 14, 0), r(7, 15, 0), r(7, 16, 0), r(7, 17, 0), r(7, 18, 0),
];
const LEAP_ATTACK_2HS: [SeqRow; 27] = [
    r(13, 0, 0), r(13, 1, 0), r(13, 2, 0), r(13, 3, 0), r(13, 4, 0), r(13, 5, 1), r(13, 6, 0), r(13, 7, 0),
    r(13, 8, 0), r(13, 9, 0), r(13, 10, 0), r(13, 11, 1), r(13, 12, 0), r(13, 13, 0), r(13, 14, 0),
    r(7, 6, 0), r(7, 7, 0), r(7, 8, 1), r(7, 9, 0), r(7, 10, 0), r(7, 11, 0), r(7, 12, 0), r(7, 13, 0), r(7, 14, 0), r(7, 15, 0), r(7, 16, 0), r(7, 17, 0),
];

/// Double Throw (`seqnum` 15, 12 rows, every weapon index): Throw (11) then Special3, attack
/// events on rows 5 and 9.
const DOUBLE_THROW: [SeqRow; 12] = [
    r(11, 2, 0), r(11, 3, 0), r(11, 4, 0), r(11, 6, 0), r(11, 7, 0), r(11, 8, 1),
    r(15, 2, 0), r(15, 4, 0), r(15, 5, 0), r(15, 7, 1), r(15, 8, 0), r(15, 10, 0),
];

/// Inferno (6) uses 15 Cast rows for all weapons. Frame 9 repeats and row 10 triggers the attack.
const INFERNO: [SeqRow; 15] = [
    r(10, 0, 0), r(10, 1, 0), r(10, 2, 0), r(10, 3, 0), r(10, 4, 0), r(10, 5, 0), r(10, 6, 0), r(10, 7, 0),
    r(10, 8, 0), r(10, 9, 0), r(10, 9, 1), r(10, 10, 0), r(10, 11, 0), r(10, 12, 0), r(10, 13, 0),
];

/// Lightning and Chain Lightning (12) use 19 Cast rows for all weapons. They skip frames 2 and 6,
/// hold frame 9 and attack on row 7.
const LIGHTNING: [SeqRow; 19] = [
    r(10, 0, 0), r(10, 1, 0), r(10, 3, 0), r(10, 4, 0), r(10, 5, 0), r(10, 7, 0), r(10, 8, 0), r(10, 9, 1),
    r(10, 9, 0), r(10, 9, 0), r(10, 9, 0), r(10, 10, 0), r(10, 9, 0), r(10, 9, 0), r(10, 9, 0), r(10, 10, 0),
    r(10, 11, 0), r(10, 12, 0), r(10, 13, 0),
];

/// Charge (4) advances on each Run frame from 0 through 7. Attack1 then plays frames 1, 4, 5
/// (sound), 6 (hit), 8, 10 and 12. Weapon indices 0 through 4 and 7 support Charge.
const CHARGE: [SeqRow; 15] = [
    r(3, 0, 1), r(3, 1, 1), r(3, 2, 1), r(3, 3, 1), r(3, 4, 1), r(3, 5, 1), r(3, 6, 1), r(3, 7, 1),
    r(7, 1, 0), r(7, 4, 0), r(7, 5, 3), r(7, 6, 1), r(7, 8, 0), r(7, 10, 0), r(7, 12, 0),
];

/// Arctic Blast (18) uses 15 Special1 rows for all weapons. Frame 9 repeats and row 10 triggers
/// the attack.
const ARCTIC_BLAST: [SeqRow; 15] = [
    r(13, 0, 0), r(13, 1, 0), r(13, 2, 0), r(13, 3, 0), r(13, 4, 0), r(13, 5, 0), r(13, 6, 0), r(13, 7, 0),
    r(13, 8, 0), r(13, 9, 0), r(13, 9, 1), r(13, 10, 0), r(13, 11, 0), r(13, 12, 0), r(13, 13, 0),
];

/// The Assassin's claw strikes (`seqnum` 16: Fists of Fire, Claws of Thunder, Blades of Ice,
/// Dragon Claw), hand to hand and one claw (weapon indices 0 and 12; 1-11 are null): Attack2 (8)
/// frames 0-11, the attack event on row 6.
const CLAW_STRIKE: [SeqRow; 12] = [
    r(8, 0, 0), r(8, 1, 0), r(8, 2, 0), r(8, 3, 0), r(8, 4, 0), r(8, 5, 0), r(8, 6, 1), r(8, 7, 0),
    r(8, 8, 0), r(8, 9, 0), r(8, 10, 0), r(8, 11, 0),
];

/// The claw strikes with two claws (`seqnum` 16, weapon index 13, 16 rows): Attack2 frames 0-6
/// (the event on row 6), then Skill4 (16) frames 3-11 (the second event on row 10).
const CLAW_STRIKE_HT2: [SeqRow; 16] = [
    r(8, 0, 0), r(8, 1, 0), r(8, 2, 0), r(8, 3, 0), r(8, 4, 0), r(8, 5, 0), r(8, 6, 1),
    r(16, 3, 0), r(16, 4, 0), r(16, 5, 0), r(16, 6, 1), r(16, 7, 0), r(16, 8, 0), r(16, 9, 0), r(16, 10, 0), r(16, 11, 0),
];

/// Dragon Flight (21) teleports on Cast frame 9 (row 9) and kicks on Kick frame 4 (row 14). All
/// weapons share the 23 rows.
const DRAGON_FLIGHT: [SeqRow; 23] = [
    r(10, 0, 0), r(10, 1, 0), r(10, 2, 0), r(10, 3, 0), r(10, 4, 0), r(10, 5, 0), r(10, 6, 0), r(10, 7, 0),
    r(10, 8, 0), r(10, 9, 1), r(12, 0, 0), r(12, 1, 0), r(12, 2, 0), r(12, 3, 0), r(12, 4, 1), r(12, 5, 0),
    r(12, 6, 0), r(12, 7, 0), r(12, 8, 0), r(12, 9, 0), r(12, 10, 0), r(12, 11, 0), r(12, 12, 0),
];

/// Blade Fury (`seqnum` 23, 19 rows, every weapon index): Cast (10) frames 0-9, 9 held twice,
/// 10 with the event (row 12), then 11-16.
const BLADE_FURY: [SeqRow; 19] = [
    r(10, 0, 0), r(10, 1, 0), r(10, 2, 0), r(10, 3, 0), r(10, 4, 0), r(10, 5, 0), r(10, 6, 0), r(10, 7, 0),
    r(10, 8, 0), r(10, 9, 0), r(10, 9, 0), r(10, 9, 0), r(10, 10, 1), r(10, 11, 0), r(10, 12, 0), r(10, 13, 0),
    r(10, 14, 0), r(10, 15, 0), r(10, 16, 0),
];

/// `N` Cast rows with frame 9 held `held` extra times, capped at the cast animation's last frame.
const fn cast_rows<const N: usize>(action: usize, held: usize) -> [SeqRow; N] {
    let mut rows = [r(10, 0, 0); N];
    let mut i = 0;
    while i < N {
        let frame = if i <= 9 { i } else if i <= 9 + held { 9 } else { i - held };
        rows[i].frame = if frame > 15 { 15 } else { frame as u8 };
        i += 1;
    }
    rows[action].event = 1;
    rows
}

/// Cleave (`seqnum` 24) by weapon index.
const CLEAVE_1H: [SeqRow; 16] = cast_rows(9, 0);
const CLEAVE_2HT: [SeqRow; 20] = cast_rows(10, 0);
const CLEAVE_2HS: [SeqRow; 18] = cast_rows(10, 0);
const CLEAVE_STF: [SeqRow; 22] = cast_rows(10, 0);
const CLEAVE_OTHER: [SeqRow; 19] = cast_rows(12, 2);

/// Mirrored Blades (`seqnum` 25) by weapon index.
const MIRROR_1H: [SeqRow; 16] = cast_rows(10, 0);
const MIRROR_2HT: [SeqRow; 21] = cast_rows(11, 0);
const MIRROR_2HS: [SeqRow; 19] = cast_rows(12, 0);
const MIRROR_BOW: [SeqRow; 18] = cast_rows(11, 0);
const MIRROR_STF: [SeqRow; 17] = cast_rows(8, 0);
const MIRROR_OTHER: [SeqRow; 17] = cast_rows(12, 2);

/// Desert Turret (`seqnum` 26, every weapon index).
const DESERT_TURRET: [SeqRow; 15] = cast_rows(10, 1);

const fn table(rows: &'static [SeqRow]) -> Option<SeqTable> {
    Some(SeqTable { rows, counter1: rows.len() as i32, counter2: rows.len() as i32 })
}

/// Maps a weapon class in `WEAPON_CLASSES` order to its sequence table index.
pub(crate) fn weapon_anim_index(weapon_class: u32) -> Option<usize> {
    const MAP: [(u32, usize); 14] =
        [(0, 0), (3, 1), (6, 2), (2, 3), (5, 4), (1, 5), (7, 6), (4, 7), (8, 8), (9, 9), (10, 10), (11, 11), (12, 12), (13, 13)];
    MAP.iter().find(|(class, _)| *class == weapon_class).map(|(_, index)| *index)
}

/// Looks up a player sequence by skill sequence number and weapon class. Missing combinations
/// return `None`.
pub(crate) fn player_table(seqnum: i32, weapon_class: u32) -> Option<SeqTable> {
    let index = weapon_anim_index(weapon_class)?;
    match (seqnum, index) {
        (1, 0) => table(&JAB_HTH),
        (1, 1) => table(&JAB_1HT),
        (1, 2) => table(&JAB_2HT),
        (8, 0) => table(&JAB_HTH),
        (8, 1) => table(&IMPALE_1HT),
        (8, 2) => table(&IMPALE_2HT),
        (10, 5 | 6) | (14, 5 | 6) => None,
        (10, _) => table(&WHIRLWIND),
        (11, _) => table(&DOUBLE_SWING),
        (13, _) => table(&LEAP),
        (14, 1 | 3) => table(&LEAP_ATTACK_1H),
        (14, 2 | 7) => table(&LEAP_ATTACK_2HT),
        (14, 4) => table(&LEAP_ATTACK_2HS),
        (14, _) => table(&LEAP_ATTACK_HTH),
        (15, _) => table(&DOUBLE_THROW),
        (6, _) => table(&INFERNO),
        (12, _) => table(&LIGHTNING),
        (4, 0..=4 | 7) => table(&CHARGE),
        (18, _) => table(&ARCTIC_BLAST),
        (16, 0 | 12) => table(&CLAW_STRIKE),
        (16, 13) => table(&CLAW_STRIKE_HT2),
        (21, _) => table(&DRAGON_FLIGHT),
        (23, _) => table(&BLADE_FURY),
        (24, 1 | 3) => table(&CLEAVE_1H),
        (24, 2) => table(&CLEAVE_2HT),
        (24, 4) => table(&CLEAVE_2HS),
        (24, 7) => table(&CLEAVE_STF),
        (24, _) => table(&CLEAVE_OTHER),
        (25, 1 | 3 | 8..=11) => table(&MIRROR_1H),
        (25, 2) => table(&MIRROR_2HT),
        (25, 4) => table(&MIRROR_2HS),
        (25, 5 | 6) => table(&MIRROR_BOW),
        (25, 7) => table(&MIRROR_STF),
        (25, _) => table(&MIRROR_OTHER),
        (26, _) => table(&DESERT_TURRET),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jab_and_impale_keep_the_weapon_specific_strike_and_sound_rows() {
        let events = |skill, class, duration| {
            let seq = player_table(skill, class).unwrap();
            assert_eq!((seq.counter1, seq.counter2), (duration, duration));
            assert_eq!(seq.rows.len(), duration as usize);
            assert!(seq.rows.iter().all(|row| row.dir == 0));
            seq.rows.iter().enumerate()
                .filter(|(_, row)| row.event != 0)
                .map(|(i, row)| (i, row.event, row.mode, row.frame))
                .collect::<Vec<_>>()
        };

        assert_eq!(player_table(1, 3).unwrap().rows[0], r(7, 5, 0));
        assert_eq!(events(1, 3, 18), [
            (1, 3, 7, 6), (3, 1, 7, 9), (7, 3, 8, 6), (9, 1, 8, 9), (13, 3, 8, 6), (15, 1, 8, 9),
        ]);
        assert_eq!(events(1, 6, 21), [
            (1, 3, 7, 7), (3, 1, 7, 10), (8, 3, 8, 6), (10, 1, 8, 10), (15, 3, 8, 6), (17, 1, 8, 10),
        ]);
        for skill in [1, 8] {
            assert_eq!(events(skill, 0, 13), [(8, 1, 7, 8)]);
        }
        assert_eq!(events(8, 3, 21), [(13, 1, 7, 7)]);
        assert_eq!(events(8, 6, 24), [(15, 1, 7, 9)]);
    }

    /// One- and two-handed thrust map to indices 1 and 2, unarmed to 0. Impale excludes bows and
    /// crossbows.
    #[test]
    fn weapon_classes_pick_the_tables() {
        assert_eq!(player_table(1, 3).unwrap().rows.len(), 18);
        assert_eq!(player_table(1, 6).unwrap().rows.len(), 21);
        assert_eq!(player_table(1, 0).unwrap().rows.len(), 13);
        assert!(player_table(1, 1).is_none());
        // Impale: hand to hand, one- and two-handed thrust only.
        assert_eq!(player_table(8, 0).unwrap().rows.len(), 13);
        assert_eq!(player_table(8, 3).unwrap().counter2, 21);
        assert_eq!(player_table(8, 6).unwrap().counter2, 24);
        assert!(player_table(8, 1).is_none() && player_table(8, 7).is_none() && player_table(8, 2).is_none());
        // Charge: weapon indices 0-4 and 7 (HTH, 1HT, 2HT, 1HS, 2HS, STF); bow (5) and
        // crossbow (6) are null.
        for class in [0, 3, 6, 2, 5, 4] {
            assert_eq!(player_table(4, class).unwrap().rows.len(), 15, "class {class}");
        }
        assert!(player_table(4, 1).is_none() && player_table(4, 7).is_none());
    }

    /// Check Barbarian sequence lengths and attack events by weapon class.
    #[test]
    fn barbarian_tables_have_the_retail_counts_and_events() {
        let events = |t: SeqTable| t.rows.iter().enumerate().filter(|(_, r)| r.event == 1).map(|(i, _)| i).collect::<Vec<_>>();
        assert_eq!(events(player_table(10, 2).unwrap()), [3, 7]);
        assert!(player_table(10, 1).is_none() && player_table(10, 7).is_none());
        assert_eq!(events(player_table(11, 2).unwrap()), [4, 9]);
        assert_eq!(player_table(11, 2).unwrap().rows[9].mode, 15);
        assert_eq!(events(player_table(13, 0).unwrap()), [5, 11, 14]);
        // Leap Attack: HTH 22, 1HT and 1HS 25, 2HT and staff 28, 2HS 27, dual classes 22.
        for (class, len) in [(0, 22), (3, 25), (2, 25), (6, 28), (4, 28), (5, 27), (8, 22), (13, 22)] {
            assert_eq!(player_table(14, class).unwrap().counter1, len, "class {class}");
        }
        assert_eq!(events(player_table(14, 3).unwrap()), [5, 11, 16]);
        assert_eq!(events(player_table(14, 6).unwrap()), [5, 11, 18]);
        assert_eq!(events(player_table(14, 5).unwrap()), [5, 11, 17]);
        assert_eq!(events(player_table(15, 0).unwrap()), [5, 9]);
    }

    #[test]
    fn warlock_weapon_tables_match_the_cast_timing() {
        use crate::monster::live::combat::skill_warlock_weapon::sequence_timing;
        let mut indexes = Vec::new();
        for class in 0..14 {
            indexes.push(weapon_anim_index(class).unwrap());
            for (skill, seqnum) in [(391, 24), (392, 25)] {
                let table = player_table(seqnum, class).unwrap();
                let timing = sequence_timing(skill, class);
                let actions: Vec<_> = table.rows.iter().enumerate().filter(|(_, row)| row.event != 0).map(|(i, _)| i).collect();
                let flags: Vec<_> = (0..timing.flags.len()).filter(|&i| timing.flags[i] != 0).collect();
                assert_eq!(table.rows.len(), timing.frames as usize, "seq {seqnum} class {class}");
                assert_eq!((table.counter1, table.counter2), (timing.frames as i32, timing.frames as i32));
                assert_eq!(actions, flags, "seq {seqnum} class {class}");
                assert!(table.rows.iter().all(|row| row.mode == 10 && row.dir == 0 && row.frame <= 15));
            }
        }
        indexes.sort_unstable();
        assert_eq!(indexes, (0..14).collect::<Vec<_>>());
    }

    #[test]
    fn warlock_cast_rows_hold_frame_nine_and_stop_at_the_last_cast_frame() {
        let frames = |seqnum, class| player_table(seqnum, class).unwrap().rows.iter().map(|row| row.frame).collect::<Vec<_>>();
        assert_eq!(frames(24, 0), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 9, 10, 11, 12, 13, 14, 15, 15]);
        assert_eq!(frames(25, 0), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 9, 10, 11, 12, 13, 14]);
        // Weapon class 4 is the staff (index 7).
        assert_eq!(frames(24, 4)[14..], [14, 15, 15, 15, 15, 15, 15, 15]);
    }

    #[test]
    fn desert_turret_is_fifteen_cast_rows_for_every_weapon() {
        for class in 0..14 {
            let table = player_table(26, class).unwrap();
            assert_eq!((table.rows.len(), table.counter1, table.counter2), (15, 15, 15), "class {class}");
            assert!(table.rows.iter().all(|row| row.mode == 10 && row.dir == 0));
            assert_eq!(table.rows.iter().map(|row| row.frame).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 10, 11, 12, 13]);
            assert_eq!(table.rows.iter().position(|row| row.event == 1), Some(10));
            assert_eq!(table.rows.iter().filter(|row| row.event != 0).count(), 1);
        }
    }
}
