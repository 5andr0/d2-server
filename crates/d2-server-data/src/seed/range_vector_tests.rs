//! Rows 1 through 7 check seed initialization and word access. Rows 53 through 88
//! cover masking, bounded offsets, half-open ranges and inclusive ranges.
//!
//! Each row contains the case number, operation, starting low and high words,
//! two arguments and the expected little-endian low, high, result and auxiliary words.

use super::Seed;

const ROWS: &[(usize, u32, u32, u32, u32, u32, &str)] = &[
    (1, 0, 0xFFFFFFFF, 0xFFFFFFFF, 0x00000000, 0x00000000, "010000009a0200000000000000000000"),
    (2, 1, 0x00000017, 0x0000002D, 0x00000000, 0x00000000, "000000009a0200000000000000000000"),
    (3, 1, 0x00000017, 0x0000002D, 0x00000001, 0x00000000, "010000009a0200000000000000000000"),
    (4, 1, 0x00000017, 0x0000002D, 0x80000000, 0x00000000, "000000809a0200000000000000000000"),
    (5, 1, 0x00000017, 0x0000002D, 0xFFFFFFFF, 0x00000000, "ffffffff9a0200000000000000000000"),
    (6, 2, 0x0000002D, 0x00000017, 0x80123456, 0xFEDCBA98, "5634128098badcfe5634128098badcfe"),
    (7, 3, 0xFACE1234, 0xF0E1D2C3, 0x00000000, 0x00000000, "3412cefac3d2e1f03412cefa00000000"),
    (53, 10, 0x00000002, 0xFFFFFFFF, 0x00000000, 0xFFFFFFEC, "89218dd50100000089218dd500000000"),
    (54, 10, 0x00000002, 0xFFFFFFFF, 0x00000001, 0xFFFFFFEC, "89218dd5010000000000000000000000"),
    (55, 10, 0x00000002, 0xFFFFFFFF, 0x00000002, 0xFFFFFFEC, "89218dd5010000000100000000000000"),
    (56, 10, 0x00000002, 0xFFFFFFFF, 0x00000008, 0xFFFFFFEC, "89218dd5010000000100000000000000"),
    (57, 10, 0x00000002, 0xFFFFFFFF, 0x0000000A, 0xFFFFFFEC, "89218dd5010000000900000000000000"),
    (58, 10, 0x00000002, 0xFFFFFFFF, 0x00000064, 0xFFFFFFEC, "89218dd5010000000100000000000000"),
    (59, 10, 0x00000002, 0xFFFFFFFF, 0x7FFFFFFF, 0xFFFFFFEC, "89218dd50100000088218d5500000000"),
    (60, 10, 0x00000002, 0xFFFFFFFF, 0x80000000, 0xFFFFFFEC, "89218dd50100000089218d5500000000"),
    (61, 10, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFEC, "89218dd50100000088218dd500000000"),
    (62, 10, 0x00000000, 0x80000001, 0x0000000A, 0xFFFFFFEC, "01000080000000000100000000000000"),
    (63, 11, 0x00000002, 0xFFFFFFFF, 0x00000000, 0xFFFFFFEC, "02000000ffffffffecffffff00000000"),
    (64, 11, 0x00000002, 0xFFFFFFFF, 0x00000001, 0xFFFFFFEC, "89218dd501000000ecffffff00000000"),
    (65, 11, 0x00000002, 0xFFFFFFFF, 0x00000002, 0xFFFFFFEC, "89218dd501000000edffffff00000000"),
    (66, 11, 0x00000002, 0xFFFFFFFF, 0x00000008, 0xFFFFFFEC, "89218dd501000000edffffff00000000"),
    (67, 11, 0x00000002, 0xFFFFFFFF, 0x0000000A, 0xFFFFFFEC, "89218dd501000000f5ffffff00000000"),
    (68, 11, 0x00000002, 0xFFFFFFFF, 0x00000064, 0xFFFFFFEC, "89218dd5010000003100000000000000"),
    (69, 11, 0x00000002, 0xFFFFFFFF, 0x7FFFFFFF, 0xFFFFFFEC, "89218dd50100000076218d5500000000"),
    (70, 11, 0x00000002, 0xFFFFFFFF, 0x80000000, 0xFFFFFFEC, "02000000ffffffffecffffff00000000"),
    (71, 11, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFEC, "02000000ffffffffecffffff00000000"),
    (72, 11, 0x00000000, 0x80000001, 0x0000000A, 0xFFFFFFEC, "0100008000000000f5ffffff00000000"),
    (73, 12, 0x00000002, 0xFFFFFFFF, 0x00000004, 0x00000004, "02000000ffffffff0400000000000000"),
    (74, 12, 0x00000002, 0xFFFFFFFF, 0x00000005, 0x00000003, "02000000ffffffff0500000000000000"),
    (75, 12, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0xFFFFFFFE, "89218dd501000000fdffffff00000000"),
    (76, 12, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000001, "89218dd501000000feffffff00000000"),
    (77, 12, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000004, "89218dd501000000feffffff00000000"),
    (78, 12, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000005, "89218dd501000000feffffff00000000"),
    (79, 12, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000007, "89218dd5010000000600000000000000"),
    (80, 12, 0x00000002, 0xFFFFFFFF, 0x80000001, 0xFFFFFFFF, "89218dd5010000008c218dd500000000"),
    (81, 13, 0x00000002, 0xFFFFFFFF, 0x00000004, 0x00000004, "02000000ffffffff0400000000000000"),
    (82, 13, 0x00000002, 0xFFFFFFFF, 0x00000005, 0x00000003, "02000000ffffffff0500000000000000"),
    (83, 13, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0xFFFFFFFE, "89218dd501000000feffffff00000000"),
    (84, 13, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000001, "89218dd5010000000100000000000000"),
    (85, 13, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000004, "89218dd501000000feffffff00000000"),
    (86, 13, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000005, "89218dd501000000ffffffff00000000"),
    (87, 13, 0x00000002, 0xFFFFFFFF, 0xFFFFFFFD, 0x00000007, "89218dd5010000000400000000000000"),
    (88, 13, 0x00000002, 0xFFFFFFFF, 0x80000001, 0xFFFFFFFF, "89218dd5010000008b218dd500000000"),
];

fn words(hex: &str) -> [u32; 4] {
    let mut out = [0; 4];
    for (index, word) in out.iter_mut().enumerate() {
        let bytes = &hex[index * 8..index * 8 + 8];
        let value = u32::from_str_radix(bytes, 16).expect("hex row");
        *word = value.swap_bytes();
    }
    out
}

#[test]
fn seed_initialization_and_range_wrapper_vectors() {
    assert_eq!(ROWS.len(), 43);
    for &(row, op, low, high, a, b, hex) in ROWS {
        let [after_low, after_high, result, auxiliary] = words(hex);
        let mut seed = Seed::from_words(low, high);
        let (actual, actual_auxiliary) = match op {
            0 => {
                seed = Seed::initial_default();
                (0, 0)
            }
            1 => {
                seed = Seed::from_initial(a);
                (0, 0)
            }
            2 => {
                seed = Seed::from_words(a, b);
                let (l, h) = seed.words();
                (l, h)
            }
            3 => (seed.low(), 0),
            10 => (seed.draw_masked(a), 0),
            11 => (seed.roll_offset(b as i32, a) as u32, 0),
            12 => (seed.roll_range(a as i32, b as i32) as u32, 0),
            13 => (seed.roll_range_inclusive(a as i32, b as i32) as u32, 0),
            _ => panic!("row {row}: unexpected op {op}"),
        };
        assert_eq!(seed.words(), (after_low, after_high), "row {row} words");
        assert_eq!(actual, result, "row {row} result");
        assert_eq!(actual_auxiliary, auxiliary, "row {row} auxiliary");
    }
}
