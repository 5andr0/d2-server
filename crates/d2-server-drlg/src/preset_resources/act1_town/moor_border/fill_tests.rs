//! Check exit paths, shrines and level presets after the Blood Moor's type-three border
//! substitution.
use super::{CommittedTownStart, PrimaryBorder, exit_links::ExitPoint, load};
use crate::seed::Seed;
use crate::data_source::DataSource;
use std::path::PathBuf;

const EXITS1: [[i32; 3]; 3] = [[923, 931, 0], [987, 931, 0], [1011, 939, 2]];
const EXITS2: [[i32; 3]; 3] = [[931, 931, 0], [995, 931, 0], [1003, 939, 2]];
const EXITS3: [[i32; 3]; 3] = [[955, 947, 2], [979, 947, 0], [979, 947, 0]];
const EXITS4: [[i32; 3]; 3] = [[963, 947, 2], [971, 947, 0], [971, 947, 0]];
const CELLS0: [[i32; 2]; 6] = [[4, 5], [3, 5], [2, 5], [2, 4], [2, 3], [1, 3]];
const VERTICES0: [[i32; 2]; 8] = [[963, 947], [955, 947], [947, 950], [936, 947], [939, 936], [941, 931], [931, 931], [923, 931]];
const CELLS1: [[i32; 2]; 5] = [[7, 5], [7, 4], [8, 4], [9, 4], [9, 3]];
const VERTICES1: [[i32; 2]; 7] = [[971, 947], [979, 947], [982, 939], [987, 941], [993, 939], [995, 931], [987, 931]];
const CELLS2: [[i32; 2]; 5] = [[7, 5], [7, 4], [8, 4], [9, 4], [10, 4]];
const VERTICES2: [[i32; 2]; 7] = [[971, 947], [979, 947], [977, 939], [987, 936], [998, 939], [1003, 939], [1011, 939]];
const LEFT_EXIT: [i32; 2] = [5, 5];
const AFTER_LINKS: [u32; 2] = [754144340, 1543268511];
const AFTER_SHRINES: [u32; 2] = [1373197853, 1024174401];
const SHRINES: [[u32; 3]; 5] = [[9, 1, 32768], [1, 2, 4096], [4, 1, 8192], [10, 3, 16384], [2, 2, 32768]];
const DECORATION_ROLL: u32 = 3727550538;
const STAMPS: [[u32; 4]; 4] = [[1, 4, 46, 0], [9, 2, 47, 3], [1, 1, 29, 2], [2, 1, 30, 0]];
const END_SEED: [u32; 2] = [624380387, 1164911433];
const PRESET: [u32; 84] = [
    0x9, 0x6, 0x6, 0x6, 0x6, 0x1a, 0x1b, 0x6, 0x6, 0x6, 0xa, 0x0,
    0x2, 0x1d, 0x1e, 0x0, 0x0, 0x1a, 0x1b, 0x0, 0x0, 0x0, 0xe, 0xa,
    0x0, 0x0, 0x0, 0xf, 0xc, 0x1a, 0x1b, 0x0, 0x0, 0x2f, 0x0, 0x7,
    0x0, 0x0, 0x0, 0x7, 0x8, 0x1a, 0x1b, 0x0, 0x34, 0x0, 0x0, 0x7,
    0x0, 0x2e, 0x0, 0xe, 0x6, 0x1a, 0x1b, 0x0, 0x0, 0x0, 0x0, 0x7,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x1c, 0x1c, 0x0, 0xf, 0xc, 0x0, 0x7,
    0x8, 0x4, 0x4, 0x4, 0x4, 0x1a, 0x1b, 0x4, 0xb, 0x8, 0x4, 0xb,
];
const OUTDOOR: [u32; 84] = [
    0x201, 0x10201, 0x20201, 0x201, 0x10201, 0x10201, 0x10201, 0x10201, 0x20201, 0x201, 0x201, 0x100,
    0x10201, 0x20200, 0x200, 0x0, 0x1000, 0x30200, 0x30200, 0x0, 0x0, 0x1000, 0x201, 0x201,
    0x10201, 0x1000, 0x1000, 0x201, 0x201, 0x30201, 0x30201, 0x0, 0x0, 0x30200, 0x0, 0x201,
    0x10201, 0x80, 0x80, 0x201, 0x201, 0x20201, 0x30201, 0x0, 0x200, 0x80, 0x1000, 0x10201,
    0x10201, 0x200, 0x80, 0x201, 0x201, 0x10201, 0x30201, 0x80, 0x80, 0x80, 0x80, 0x30601,
    0x10201, 0x0, 0x80, 0x80, 0x80, 0x10200, 0x20200, 0x80, 0x201, 0x201, 0x0, 0x201,
    0x201, 0x10201, 0x201, 0x20201, 0x10201, 0x20201, 0x20201, 0x10201, 0x201, 0x201, 0x10201, 0x201,
];
const LINK: [u32; 84] = [
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
    0x20, 0x0, 0x0, 0x0, 0x2000, 0x0, 0x0, 0x0, 0x0, 0x8000, 0x0, 0x0,
    0x20, 0x1000, 0x8000, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x10,
    0x20, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x4000, 0x10,
    0x20, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x10,
    0x20, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x10,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x10,
];
const MISC: [u32; 84] = [
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
    0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0, 0x0,
];

pub fn installed() -> DataSource {
    let path =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}

/// The Blood Moor after the type-three substitution.
pub(super) fn after_border_border(data: &mut DataSource) -> PrimaryBorder {
    let start = CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    };
    let mut b = load(data, start, 3, 0).unwrap();
    b.first_border_cliffs_group(data).unwrap();
    for _ in 1..15 {
        b.advance_border_cliffs_group().unwrap();
    }
    b.first_corner_fill(data).unwrap();
    b.apply_border_middle(data).unwrap();
    b.apply_border_diag(data).unwrap();
    b.apply_town_transitions(data).unwrap();
    b.apply_border_border(data).unwrap();
    assert_eq!(b.level_seed(), &Seed::from_words(0xae04_8561, 0x512b_ff88));
    b
}

fn points(raw: &[[i32; 3]]) -> Vec<ExitPoint> {
    raw.iter()
        .map(|&[x, y, kind]| ExitPoint {
            x,
            y,
            kind: kind as u8,
        })
        .collect()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn exit_links_shrines_and_level_presets_follow_the_source_order() {
    let mut data = installed();
    let mut b = after_border_border(&mut data);
    assert!(b.spawn_level_presets(&mut data).is_err());

    let links = b.link_outdoor_room_exits().unwrap().clone();
    assert_eq!(links.exits, points(&EXITS1));
    assert_eq!(links.snapped_exits, points(&EXITS2));
    assert_eq!(links.snapped_targets, points(&EXITS3));
    assert_eq!(links.targets, points(&EXITS4));
    assert_eq!(links.left_exit, LEFT_EXIT);
    let cells: [&[[i32; 2]]; 3] = [&CELLS0, &CELLS1, &CELLS2];
    let vertices: [&[[i32; 2]]; 3] = [&VERTICES0, &VERTICES1, &VERTICES2];
    assert_eq!(links.paths.len(), 3);
    for (i, path) in links.paths.iter().enumerate() {
        assert_eq!(path.cells.as_deref(), Some(cells[i]), "path {i}");
        assert_eq!(path.vertices, vertices[i], "path {i}");
    }
    assert_eq!(b.level_seed(), &Seed::from_words(AFTER_LINKS[0], AFTER_LINKS[1]));
    // A second call is cached and draws nothing.
    b.link_outdoor_room_exits().unwrap();
    assert_eq!(b.level_seed(), &Seed::from_words(AFTER_LINKS[0], AFTER_LINKS[1]));

    let result = b.spawn_level_presets(&mut data).unwrap().clone();
    assert_eq!(result.shrines, SHRINES);
    assert_eq!(result.decoration_roll, DECORATION_ROLL);
    assert_eq!(result.stamps, STAMPS);
    assert_eq!(b.level_seed(), &Seed::from_words(END_SEED[0], END_SEED[1]));
    assert_eq!(b.preset(), PRESET);
    assert_eq!(b.outdoor(), OUTDOOR);
    assert_eq!(b.link(), LINK);
    assert_eq!(b.misc(), MISC);
    b.spawn_level_presets(&mut data).unwrap();
    assert_eq!(b.level_seed(), &Seed::from_words(END_SEED[0], END_SEED[1]));
}

#[test]
fn path_direction_index_keeps_only_the_low_bit_of_a_positive_minor_delta() {
    // For dx = 4 and dy = 2, the minor delta contributes dy & 1 = 0.
    assert_eq!(super::exit_links::direction_index_for_test([0, 0], [4, 2]), 2 * 5 + 12);
    assert_eq!(super::exit_links::direction_index_for_test([0, 0], [4, 1]), 2 * 5 + 12 + 1);
    assert_eq!(super::exit_links::direction_index_for_test([0, 0], [-1, -4]), 5);
    assert_eq!(super::exit_links::direction_index_for_test([0, 0], [3, -3]), 2 * 5 + 12 - 2);
}
