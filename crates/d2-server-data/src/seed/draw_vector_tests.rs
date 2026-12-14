//! Seed vectors for raw draws, successor states and guarded bounds.
//! Row numbers are shared with the range tests.

use super::Seed;

type Words = (u32, u32);

const CARRY: [Words; 2] = [(2, u32::MAX), (0xD58D_2189, 1)];
const HIGH_BIT: [Words; 2] = [(0, 0x8000_0001), (0x8000_0001, 0)];

#[test]
fn seed_draw_and_guarded_bound_vectors() {
    // Each group checks the same successor from a fresh seed for the raw
    // draw and both representations of the next state.
    for (rows, start, result, after) in [
        ([8, 9, 10], (0, 0), 0, (0, 0)),
        ([11, 12, 13], (1, 666), 0x6AC6_935F, (0x6AC6_935F, 0)),
        ([14, 15, 16], CARRY[0], 0xD58D_2189, CARRY[1]),
        ([17, 18, 19], HIGH_BIT[0], 0x8000_0001, HIGH_BIT[1]),
        (
            [20, 21, 22],
            (u32::MAX, u32::MAX),
            0x9539_6F3A,
            (0x9539_6F3A, 0x6AC6_90C5),
        ),
    ] {
        for row in rows {
            let mut seed = Seed::from_words(start.0, start.1);
            let actual = seed.draw();
            assert_outcome(row, "raw draw", actual, &seed, result, after);
            // The all-zero fixed point cannot distinguish zero draws from one.
            if start != after {
                assert_draw_count(row, "raw draw", &seed, &[start, after], 1);
            }
        }
    }

    // All three bounded selections in each group yield the same value and state.
    for (rows, checkpoints, bound, result, after) in [
        ([23, 33, 43], CARRY, 0, 0, CARRY[0]),
        ([24, 34, 44], CARRY, 1, 0, CARRY[1]),
        ([25, 35, 45], CARRY, 2, 1, CARRY[1]),
        ([26, 36, 46], CARRY, 8, 1, CARRY[1]),
        ([27, 37, 47], CARRY, 10, 9, CARRY[1]),
        ([28, 38, 48], CARRY, 100, 69, CARRY[1]),
        ([29, 39, 49], CARRY, i32::MAX, 0x558D_218A, CARRY[1]),
        ([30, 40, 50], CARRY, i32::MIN, 0, CARRY[0]),
        ([31, 41, 51], CARRY, -1, 0, CARRY[0]),
        ([32, 42, 52], HIGH_BIT, 10, 9, HIGH_BIT[1]),
    ] {
        let start = checkpoints[0];
        for row in rows {
            let mut seed = Seed::from_words(start.0, start.1);
            let actual = seed.draw_below(bound);
            assert_outcome(row, "guarded bound", actual, &seed, result, after);
            assert_draw_count(
                row,
                "guarded bound",
                &seed,
                &checkpoints,
                usize::from(bound > 0),
            );
        }
    }

    // Each chain starts with a raw draw. In row 89 the starting low word
    // is zero, so only the high word contributes and there is no carry.
    // Row 90 reuses the first draw from row 14.
    for (row, bound, checkpoints @ [start, after_raw, after_bounded], result) in [
        (89, 10, [(0, 1), (1, 0), (0x6AC6_90C5, 0)], 5),
        (90, 13, [CARRY[0], CARRY[1], (0x626D_DE6E, 0x5912_13CE)], 11),
    ] {
        let mut seed = Seed::from_words(start.0, start.1);
        let raw = seed.draw();
        assert_outcome(row, "chain raw draw", raw, &seed, after_raw.0, after_raw);
        assert_draw_count(row, "chain raw draw", &seed, &checkpoints, 1);

        let guarded = seed.draw_below(0);
        assert_outcome(row, "chain zero bound", guarded, &seed, 0, after_raw);
        assert_draw_count(row, "chain zero bound", &seed, &checkpoints, 1);

        let bounded = seed.draw_below(bound);
        assert_outcome(
            row,
            "chain positive bound",
            bounded,
            &seed,
            result,
            after_bounded,
        );
        assert_draw_count(row, "chain positive bound", &seed, &checkpoints, 2);
    }
}

fn assert_outcome(row: usize, step: &str, actual: u32, seed: &Seed, result: u32, after: Words) {
    assert_eq!(actual, result, "receipt row {row}, {step}, output");
    assert_eq!(seed.low, after.0, "receipt row {row}, {step}, low word");
    assert_eq!(seed.high, after.1, "receipt row {row}, {step}, high word");
}

fn assert_draw_count(row: usize, step: &str, seed: &Seed, checkpoints: &[Words], expected: usize) {
    // Each checkpoint is a distinct state at the corresponding draw count.
    // Seed exposes no counter, so this check observes the finite prefix only.
    let actual = checkpoints
        .iter()
        .position(|&words| words == (seed.low, seed.high));
    assert_eq!(
        actual,
        Some(expected),
        "receipt row {row}, {step}, draw count"
    );
}
