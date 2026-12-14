//! Installed LvlSub 3 after the east town transition and a two-hit authored control.
use super::{CommittedTownStart, PrimaryBorder, border_border::BorderAction, load};
use crate::{preset_resources::fixtures::write_archive, seed::Seed};
use crate::data_source::DataSource;
use std::path::PathBuf;

const GROUPS: [[usize; 5]; 20] = [
    [0, 80, 5, 5, 10],
    [0, 52, 5, 5, 10],
    [0, 28, 5, 5, 10],
    [0, 0, 5, 5, 10],
    [0, 86, 5, 4, 5],
    [0, 58, 4, 5, 5],
    [0, 34, 5, 4, 5],
    [0, 6, 4, 5, 5],
    [0, 95, 4, 4, 1],
    [0, 70, 4, 4, 1],
    [0, 43, 4, 4, 1],
    [0, 18, 4, 4, 1],
    [0, 91, 5, 3, 1],
    [0, 64, 3, 5, 1],
    [0, 39, 5, 3, 1],
    [0, 12, 3, 5, 1],
    [0, 100, 4, 3, 1],
    [0, 75, 3, 4, 1],
    [0, 48, 4, 3, 1],
    [0, 23, 3, 4, 1],
];
const ENDS: [[u32; 2]; 20] = [
    [1037894331, 973808672],
    [186346733, 490079974],
    [290211772, 363970992],
    [929343296, 507606578],
    [3395374691, 872067465],
    [2605791264, 1252229629],
    [2814195742, 1092341329],
    [2756926126, 1725157440],
    [4147204776, 501724443],
    [470628507, 1318180965],
    [1390136264, 627378660],
    [328054598, 472534870],
    [2925776155, 482217855],
    [1298727429, 51081917],
    [2642241383, 1775000883],
    [4183988598, 1789077753],
    [2082513235, 1398544670],
    [1374566144, 553976302],
    [3676592320, 1526884024],
    [2919531873, 1361837960],
];
const SHUFFLED: [[u32; 2]; 20] = [
    [1037894331, 973808672],
    [186346733, 490079974],
    [290211772, 363970992],
    [929343296, 507606578],
    [3395374691, 872067465],
    [2605791264, 1252229629],
    [2814195742, 1092341329],
    [2756926126, 1725157440],
    [4147204776, 501724443],
    [470628507, 1318180965],
    [1390136264, 627378660],
    [328054598, 472534870],
    [2925776155, 482217855],
    [1298727429, 51081917],
    [2642241383, 1775000883],
    [4183988598, 1789077753],
    [3353081412, 1421729535],
    [1374566144, 553976302],
    [3676592320, 1526884024],
    [2919531873, 1361837960],
];
// X-fastest lattice indices in shuffled order for each of the 20 groups.
const ORDER: [u8; 668] = [
    21, 19, 5, 2, 17, 12, 6, 15, 20, 16, 22, 3, 23, 13, 8, 9, 11, 4, 14, 10, 18, 0, 7, 1, 10, 15,
    12, 3, 5, 22, 19, 2, 6, 7, 14, 1, 9, 13, 8, 20, 0, 16, 18, 17, 21, 11, 4, 23, 15, 1, 12, 0, 18,
    10, 6, 13, 20, 17, 5, 11, 3, 7, 8, 22, 21, 4, 14, 19, 2, 16, 23, 9, 4, 15, 11, 19, 5, 18, 17,
    21, 7, 0, 6, 10, 22, 12, 14, 2, 16, 20, 1, 3, 8, 13, 9, 23, 31, 17, 25, 13, 20, 27, 6, 18, 2,
    29, 30, 22, 1, 0, 24, 19, 15, 16, 7, 11, 5, 21, 14, 8, 23, 9, 26, 3, 12, 10, 4, 28, 0, 14, 5,
    24, 4, 15, 12, 25, 7, 13, 10, 9, 21, 23, 6, 8, 18, 17, 26, 19, 20, 1, 22, 2, 11, 3, 16, 24, 29,
    5, 3, 17, 27, 23, 26, 19, 16, 10, 11, 15, 4, 8, 21, 1, 13, 28, 30, 20, 2, 0, 9, 22, 25, 14, 31,
    18, 7, 6, 12, 19, 3, 26, 9, 0, 22, 2, 7, 23, 4, 17, 11, 8, 18, 25, 15, 1, 21, 16, 13, 10, 20,
    6, 5, 24, 12, 14, 13, 16, 21, 3, 4, 19, 6, 28, 27, 34, 17, 10, 33, 9, 31, 8, 0, 23, 11, 5, 1,
    7, 22, 29, 12, 25, 26, 15, 18, 2, 14, 30, 20, 35, 24, 32, 3, 9, 2, 11, 4, 5, 0, 7, 28, 16, 23,
    32, 13, 17, 24, 30, 15, 21, 34, 20, 10, 14, 22, 19, 6, 29, 35, 27, 26, 25, 18, 31, 12, 8, 33,
    1, 30, 18, 25, 7, 1, 5, 24, 33, 28, 17, 34, 15, 12, 8, 35, 19, 0, 27, 29, 11, 20, 23, 31, 4,
    16, 32, 26, 22, 21, 2, 14, 13, 6, 9, 3, 10, 30, 21, 0, 8, 7, 10, 22, 27, 3, 13, 29, 20, 12, 31,
    14, 15, 19, 1, 9, 16, 23, 5, 32, 2, 34, 6, 11, 24, 35, 17, 18, 26, 4, 33, 25, 28, 2, 6, 4, 15,
    24, 13, 3, 0, 8, 32, 35, 18, 34, 1, 5, 17, 11, 36, 20, 33, 26, 27, 21, 23, 9, 7, 25, 12, 37,
    14, 30, 31, 39, 19, 16, 22, 29, 28, 38, 10, 4, 0, 13, 2, 16, 15, 6, 17, 8, 14, 1, 11, 28, 7, 9,
    12, 27, 19, 26, 25, 3, 21, 18, 23, 5, 24, 20, 10, 22, 29, 38, 33, 2, 18, 10, 4, 36, 1, 12, 6,
    7, 21, 37, 13, 14, 16, 39, 24, 23, 19, 34, 11, 28, 31, 3, 25, 17, 0, 29, 20, 30, 26, 32, 15, 5,
    9, 22, 8, 27, 35, 21, 15, 10, 18, 16, 2, 5, 6, 28, 24, 7, 11, 19, 1, 9, 3, 13, 17, 4, 8, 12,
    23, 29, 22, 0, 14, 26, 27, 20, 25, 0, 11, 2, 41, 40, 13, 20, 9, 38, 22, 36, 25, 10, 16, 17, 18,
    23, 24, 39, 1, 35, 28, 37, 42, 43, 7, 15, 33, 21, 26, 30, 8, 32, 14, 34, 31, 4, 5, 6, 19, 29,
    3, 27, 12, 44, 4, 11, 38, 20, 10, 32, 37, 7, 34, 26, 16, 2, 17, 13, 3, 35, 24, 33, 14, 19, 39,
    8, 22, 23, 21, 36, 30, 27, 28, 25, 29, 18, 0, 5, 1, 12, 15, 31, 6, 9, 40, 32, 28, 9, 4, 37, 39,
    7, 3, 25, 10, 33, 43, 13, 8, 30, 12, 16, 29, 19, 20, 41, 24, 5, 21, 0, 22, 27, 23, 6, 15, 1,
    17, 11, 34, 18, 36, 2, 38, 44, 26, 14, 42, 31, 35, 0, 6, 14, 27, 26, 5, 22, 16, 19, 39, 29, 7,
    13, 8, 11, 23, 9, 2, 12, 1, 37, 21, 31, 33, 24, 34, 20, 25, 28, 17, 30, 15, 32, 3, 4, 18, 36,
    10, 38, 35,
];
// Each rejected origin reports its first failed predicate, local coordinates and both words.
const DETAILS: [[u32; 5]; 57] = [
    [3, 0, 0, 0, 197121],
    [3, 0, 0, 0, 513],
    [3, 0, 0, 0, 66049],
    [3, 0, 0, 0, 131585],
    [3, 2, 0, 0, 513],
    [3, 1, 0, 0, 197120],
    [3, 3, 0, 0, 513],
    [3, 4, 0, 0, 513],
    [3, 0, 0, 0, 197120],
    [3, 4, 0, 0, 197120],
    [3, 2, 0, 0, 197120],
    [3, 3, 0, 0, 197120],
    [3, 1, 0, 0, 513],
    [3, 2, 1, 0, 513],
    [3, 1, 1, 0, 512],
    [1, 1, 0, 6, 0],
    [3, 4, 1, 0, 197120],
    [1, 1, 0, 6, 26],
    [3, 0, 1, 0, 66049],
    [1, 1, 0, 6, 15],
    [3, 0, 1, 0, 197120],
    [1, 1, 0, 6, 27],
    [1, 2, 0, 6, 26],
    [1, 3, 0, 6, 10],
    [1, 1, 0, 6, 12],
    [1, 3, 0, 6, 26],
    [3, 1, 0, 0, 66049],
    [3, 1, 0, 0, 197121],
    [3, 1, 0, 0, 131585],
    [1, 0, 1, 5, 27],
    [1, 0, 1, 5, 0],
    [3, 1, 0, 0, 512],
    [3, 0, 1, 0, 512],
    [3, 1, 1, 0, 513],
    [1, 3, 1, 7, 0],
    [1, 1, 0, 6, 8],
    [1, 1, 0, 6, 7],
    [1, 1, 0, 6, 52],
    [3, 0, 0, 0, 512],
    [3, 3, 1, 0, 513],
    [3, 2, 2, 0, 513],
    [1, 2, 0, 6, 10],
    [3, 3, 1, 0, 197120],
    [3, 3, 0, 0, 66049],
    [3, 2, 0, 0, 512],
    [3, 4, 0, 0, 198145],
    [3, 0, 1, 0, 513],
    [1, 2, 1, 7, 0],
    [1, 2, 1, 7, 15],
    [1, 2, 2, 7, 14],
    [2, 2, 2, 0, 198145],
    [1, 1, 0, 6, 14],
    [1, 0, 1, 5, 52],
    [3, 3, 0, 0, 198145],
    [2, 2, 1, 0, 198145],
    [1, 2, 1, 7, 14],
    [3, 2, 0, 0, 66049],
];
const FAILURES: [u8; 667] = [
    0, 1, 2, 3, 4, 5, 2, 6, 1, 2, 0, 1, 7, 8, 2, 9, 10, 2, 8, 11, 12, 1, 2, 2, 11, 6, 5, 1, 2, 0,
    1, 3, 2, 2, 8, 2, 13, 8, 2, 1, 1, 2, 12, 4, 0, 10, 2, 14, 15, 16, 17, 18, 19, 15, 20, 21, 17,
    15, 21, 15, 22, 23, 15, 15, 21, 17, 15, 24, 25, 15, 15, 15, 26, 6, 10, 12, 26, 12, 4, 27, 28,
    26, 26, 11, 29, 5, 7, 12, 6, 27, 28, 26, 30, 5, 9, 7, 31, 4, 4, 8, 1, 1, 2, 12, 3, 3, 0, 0, 2,
    1, 2, 1, 6, 2, 2, 10, 2, 0, 8, 2, 7, 9, 12, 1, 5, 11, 2, 1, 1, 8, 2, 0, 2, 8, 10, 14, 2, 5, 13,
    2, 1, 0, 2, 3, 2, 4, 32, 4, 12, 2, 1, 3, 33, 1, 34, 15, 21, 21, 22, 15, 35, 15, 36, 24, 15, 15,
    15, 15, 17, 15, 21, 16, 21, 17, 15, 17, 25, 18, 15, 15, 15, 15, 37, 19, 23, 20, 17, 4, 26, 6,
    30, 26, 27, 12, 28, 27, 26, 4, 11, 12, 6, 30, 29, 28, 12, 6, 5, 30, 12, 26, 26, 29, 10, 5, 5,
    6, 1, 1, 2, 4, 2, 4, 2, 31, 4, 13, 0, 2, 1, 3, 1, 0, 11, 2, 2, 2, 1, 12, 10, 14, 6, 8, 2, 3, 8,
    1, 12, 38, 0, 3, 1, 2, 3, 33, 2, 2, 1, 2, 4, 34, 0, 3, 5, 4, 0, 1, 8, 1, 31, 12, 13, 8, 1, 4,
    2, 12, 38, 2, 32, 14, 2, 1, 10, 3, 0, 2, 35, 15, 15, 39, 40, 21, 15, 15, 15, 15, 37, 15, 15,
    41, 15, 15, 18, 15, 36, 15, 19, 21, 17, 17, 15, 21, 15, 17, 24, 42, 21, 17, 20, 15, 22, 15, 12,
    12, 26, 12, 28, 30, 27, 6, 26, 5, 12, 12, 10, 28, 5, 29, 4, 28, 30, 6, 27, 26, 27, 12, 31, 26,
    11, 29, 43, 4, 6, 6, 26, 44, 30, 4, 3, 2, 2, 6, 2, 8, 1, 1, 2, 2, 1, 12, 12, 2, 2, 4, 10, 1, 1,
    4, 12, 1, 0, 7, 9, 2, 4, 5, 2, 8, 0, 31, 45, 1, 2, 0, 3, 1, 0, 11, 2, 1, 46, 3, 8, 8, 2, 47, 3,
    5, 2, 48, 32, 2, 1, 33, 14, 12, 0, 0, 1, 49, 47, 1, 2, 1, 2, 2, 12, 50, 15, 15, 25, 19, 15, 17,
    17, 16, 17, 20, 23, 21, 21, 21, 15, 15, 15, 15, 15, 24, 51, 15, 17, 37, 22, 15, 15, 18, 21, 17,
    15, 36, 15, 15, 21, 15, 15, 15, 35, 22, 4, 5, 30, 4, 29, 12, 26, 26, 52, 27, 28, 30, 12, 28,
    12, 26, 10, 30, 26, 12, 30, 12, 4, 12, 26, 5, 29, 30, 30, 27, 1, 11, 3, 2, 1, 5, 12, 2, 12, 1,
    2, 14, 13, 6, 4, 2, 0, 0, 1, 2, 38, 4, 4, 0, 2, 8, 0, 1, 6, 1, 3, 3, 8, 31, 1, 2, 2, 2, 4, 12,
    1, 2, 10, 53, 2, 48, 38, 2, 2, 12, 31, 2, 1, 0, 8, 3, 47, 46, 1, 3, 1, 1, 5, 12, 54, 3, 12, 1,
    49, 0, 2, 14, 32, 0, 50, 47, 1, 2, 2, 33, 8, 55, 2, 1, 17, 21, 15, 15, 17, 15, 22, 39, 22, 15,
    15, 15, 15, 17, 41, 35, 15, 15, 36, 15, 19, 21, 15, 21, 24, 18, 17, 15, 21, 20, 15, 40, 15, 15,
    37, 15, 15, 42, 51, 15, 15, 21, 15, 17, 15, 26, 26, 5, 30, 29, 26, 12, 29, 12, 56, 4, 28, 10,
    12, 30, 12, 12, 12, 30, 28, 31, 4, 4, 12, 27, 28, 30, 27, 52, 30, 30, 5, 12, 26, 26, 4, 44, 30,
    30, 27,
];
const CALLBACKS: [[u32; 6]; 12] = [
    [7, 4, 0, 0, 0, 0],
    [8, 4, 0, 0, 0, 0],
    [9, 4, 0, 0, 0, 0],
    [10, 4, 0, 0, 0, 0],
    [7, 5, 0, 0, 0, 0],
    [8, 5, 0, 0, 15, 513],
    [9, 5, 0, 0, 12, 513],
    [10, 5, 0, 0, 0, 0],
    [7, 6, 4, 66049, 4, 66049],
    [8, 6, 4, 513, 11, 513],
    [9, 6, 4, 131585, 8, 513],
    [10, 6, 4, 66049, 4, 66049],
];
const CHANGES: [[u32; 6]; 4] = [
    [8, 5, 0, 0, 15, 513],
    [9, 5, 0, 0, 12, 513],
    [8, 6, 4, 513, 11, 513],
    [9, 6, 4, 131585, 8, 513],
];
const PRESET: [u32; 84] = [
    9, 6, 6, 6, 6, 26, 27, 6, 6, 6, 10, 0, 2, 0, 0, 0, 0, 26, 27, 0, 0, 0, 14, 10, 0, 0, 0, 15, 12,
    26, 27, 0, 0, 0, 0, 7, 0, 0, 0, 7, 8, 26, 27, 0, 52, 0, 0, 7, 0, 0, 0, 14, 6, 26, 27, 0, 0, 0,
    0, 7, 0, 0, 0, 0, 0, 28, 28, 0, 15, 12, 0, 7, 8, 4, 4, 4, 4, 26, 27, 4, 11, 8, 4, 11,
];
const OUTDOOR: [u32; 84] = [
    513, 66049, 131585, 513, 66049, 66049, 66049, 66049, 131585, 513, 513, 256, 66049, 0, 0, 0, 0,
    197120, 197120, 0, 0, 0, 513, 513, 66049, 0, 0, 513, 513, 197121, 197121, 0, 0, 0, 0, 513,
    66049, 0, 0, 513, 513, 131585, 197121, 0, 512, 0, 0, 66049, 66049, 0, 0, 513, 513, 66049,
    197121, 0, 0, 0, 0, 198145, 66049, 0, 0, 0, 0, 66048, 131584, 0, 513, 513, 0, 513, 513, 66049,
    513, 131585, 66049, 131585, 131585, 66049, 513, 513, 66049, 513,
];

fn installed() -> DataSource {
    let path =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}
fn diag(data: &mut DataSource) -> PrimaryBorder {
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
    b
}
fn commit_transition(b: &mut PrimaryBorder, data: &mut DataSource) {
    b.apply_town_transitions(data).unwrap();
    assert_eq!(b.writes().len(), 72);
    assert_eq!(b.level_seed(), &entry_seed());
    assert_eq!((b.dimensions(), b.wilderness_flags()), ([12, 7], 0x450));
}
fn entry_seed() -> Seed {
    Seed::from_words(0xeb18_7f71, 0x0bea_4ecd)
}
fn exit_seed() -> Seed {
    Seed::from_words(0xae04_8561, 0x512b_ff88)
}

#[derive(Debug, PartialEq, Eq)]
struct Controls {
    dimensions: [usize; 2],
    flags: u32,
    vertices: Vec<[u32; 3]>,
    vis: [i32; 8],
    warp: [i32; 8],
    orth: [i32; 2],
    link: Vec<u32>,
    misc: Vec<u32>,
    cycles: Vec<[u32; 3]>,
    corner: Option<[u32; 4]>,
    cursor: usize,
    cliffs: Vec<Vec<[u32; 7]>>,
    middle: String,
    diag: String,
    transitions: String,
}
fn controls(b: &PrimaryBorder) -> Controls {
    let cliffs = b.border_cliffs_progress().unwrap();
    Controls {
        dimensions: b.dimensions(),
        flags: b.wilderness_flags(),
        vertices: b.vertices().to_vec(),
        vis: *b.vis(),
        warp: *b.warp(),
        orth: b.orth_levels(),
        link: b.link().to_vec(),
        misc: b.misc().to_vec(),
        cycles: b.cycles().to_vec(),
        corner: b.corner_fill,
        cursor: cliffs.next_group(),
        cliffs: (0..15)
            .map(|i| cliffs.rejections_for(i).unwrap().to_vec())
            .collect(),
        middle: format!("{:?}", b.border_middle_result()),
        diag: format!("{:?}", b.border_diag_result()),
        transitions: format!("{:?}", b.town_transition_result()),
    }
}
#[derive(Debug, PartialEq, Eq)]
struct Terrain {
    preset: Vec<u32>,
    outdoor: Vec<u32>,
    writes: Vec<[u32; 4]>,
    seed: Seed,
}
fn terrain(b: &PrimaryBorder) -> Terrain {
    Terrain {
        preset: b.preset().to_vec(),
        outdoor: b.outdoor().to_vec(),
        writes: b.writes().to_vec(),
        seed: b.level_seed().clone(),
    }
}
fn archives(
    base: &[(&str, &[u8])],
    patch: &[(&str, &[u8])],
) -> (tempfile::TempDir, DataSource) {
    let tmp = tempfile::tempdir().unwrap();
    write_archive(tmp.path().join("d2data.mpq"), base);
    if !patch.is_empty() {
        write_archive(tmp.path().join("Patch_D2.mpq"), patch);
    }
    let data = DataSource::open_legacy(tmp.path(), false).unwrap();
    (tmp, data)
}

fn check_installed(b: &PrimaryBorder, old: &Terrain) {
    use BorderAction::{Clear, Keep, Stamp};
    let actions = [
        Clear, Clear, Clear, Clear, Clear, Stamp, Stamp, Clear, Keep, Stamp, Stamp, Keep,
    ];
    let groups = &b.border_border_result().unwrap().groups;
    assert_eq!(groups.len(), 20);
    let (mut order_pos, mut failure_pos) = (0, 0);
    for (i, g) in groups.iter().enumerate() {
        let [x, y, w, h, variants] = GROUPS[i];
        assert_eq!(
            (g.group.origin, g.group.size, g.group.variants),
            ([x, y], [w, h], variants)
        );
        let cols = 13 - w;
        let size = cols * (8 - h);
        assert_eq!(g.order.len(), size);
        let mut rejections = g.rejections.iter();
        for (k, &[x, y]) in g.order.iter().enumerate() {
            let packed = usize::from(ORDER[order_pos + k]);
            assert_eq!(
                [x, y],
                [(packed % cols) as u32, (packed / cols) as u32],
                "group {i} origin {k}"
            );
            if i == 16 && k == 24 {
                assert_eq!([x, y], [7, 4]);
            } else {
                let [reason, dx, dy, want, seen] = DETAILS[usize::from(FAILURES[failure_pos])];
                assert_eq!(
                    rejections.next(),
                    Some(&[x, y, reason, dx, dy, want, seen]),
                    "group {i} rejection {k}"
                );
                failure_pos += 1;
            }
        }
        assert!(rejections.next().is_none());
        order_pos += size;
        let [lo, hi] = ENDS[i];
        assert_eq!(g.end_seed, Seed::from_words(lo, hi));
        if i == 16 {
            assert_eq!(g.hits.len(), 1);
            let hit = &g.hits[0];
            assert_eq!((hit.origin, hit.variant), ([7, 4], 0));
            assert_eq!(hit.callbacks.len(), 12);
            for (j, cb) in hit.callbacks.iter().enumerate() {
                assert_eq!((cb.action, cb.words), (actions[j], CALLBACKS[j]));
            }
        } else {
            assert!(g.hits.is_empty());
        }
    }
    assert_eq!((order_pos, failure_pos), (668, 667));
    assert_eq!(b.preset(), &PRESET);
    assert_eq!(b.outdoor(), &OUTDOOR);
    let changes: Vec<_> = (0..84)
        .filter_map(|i| {
            let (p, o, np, no) = (old.preset[i], old.outdoor[i], b.preset()[i], b.outdoor()[i]);
            ((p, o) != (np, no)).then_some([(i % 12) as u32, (i / 12) as u32, p, o, np, no])
        })
        .collect();
    assert_eq!(changes, CHANGES);
    assert_eq!(
        [b.preset()[0], b.outdoor()[0], b.link()[0], b.misc()[0]],
        [9, 0x201, 0, 0]
    );
    let (prefix, stamps) = b.writes().split_at(old.writes.len());
    assert_eq!(prefix, old.writes.as_slice());
    assert_eq!(
        stamps,
        &[[8, 5, 15, 0], [9, 5, 12, 0], [8, 6, 11, 0], [9, 6, 8, 0]]
    );
    assert_eq!(b.level_seed(), &exit_seed());
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn type_three_requires_the_transition_and_caches_all_twenty_groups() {
    let mut data = installed();
    let mut b = diag(&mut data);
    let (old, saved) = (terrain(&b), controls(&b));
    assert!(b.apply_border_border(&mut data).is_err());
    assert!(b.border_border_result().is_none());
    assert_eq!(terrain(&b), old);
    assert_eq!(controls(&b), saved);
    commit_transition(&mut b, &mut data);
    let (old, saved) = (terrain(&b), controls(&b));
    b.apply_border_border(&mut data).unwrap();
    check_installed(&b, &old);
    assert_eq!(controls(&b), saved);
    let (_dir, mut empty) = archives(&[("fixture", b"cache only")], &[]);
    b.first_border_cliffs_group(&mut empty).unwrap();
    b.advance_border_cliffs_group().unwrap();
    b.first_corner_fill(&mut empty).unwrap();
    b.apply_border_middle(&mut empty).unwrap();
    b.apply_border_diag(&mut empty).unwrap();
    b.apply_town_transitions(&mut empty).unwrap();
    b.apply_border_border(&mut empty).unwrap();
    check_installed(&b, &old);
    assert_eq!(controls(&b), saved);
}

#[test]
fn the_twenty_shuffles_and_one_variant_draw_use_the_continuing_level_seed() {
    let mut seed = entry_seed();
    let mut position = 0;
    for (i, &[_, _, w, h, variants]) in GROUPS.iter().enumerate() {
        let n = (13 - w) * (8 - h);
        let mut order: Vec<u8> = (0..n as u8).collect();
        for _ in 0..n {
            let a = seed.draw_below(n as i32);
            let b = seed.draw_below(n as i32);
            order.swap(a as usize, b as usize);
        }
        assert_eq!(order.as_slice(), &ORDER[position..position + n]);
        let [lo, hi] = SHUFFLED[i];
        assert_eq!(seed, Seed::from_words(lo, hi));
        if i == 16 {
            assert_eq!(variants, 1);
            assert_eq!(seed.draw_below(1), 0);
        }
        let [lo, hi] = ENDS[i];
        assert_eq!(seed, Seed::from_words(lo, hi));
        position += n;
    }
    assert_eq!(2 * position + 1, 1337);
    assert_eq!(seed, exit_seed());
}

const SUB: &str = r"data\global\excel\lvlsub.bin";
const PREST: &str = r"data\global\excel\lvlprest.bin";
const DS1: &str = r"data\global\tiles\Act1\Outdoors\BorderBorder.ds1";
const WALL: usize = 79;
const GROUP_START: usize = WALL + 20 * 65 * 103 + 8;
fn put(out: &mut [u8], off: usize, n: u32) {
    out[off..off + 4].copy_from_slice(&n.to_le_bytes());
}
fn wall(b: &mut [u8], x: usize, y: usize, n: u32) {
    put(b, WALL + 4 * (65 * y + x), n);
}
fn authored_template() -> Vec<u8> {
    let mut b = vec![0; GROUP_START + 20 * 20 + 4];
    for (i, n) in [17, 64, 102, 0, 2, 1].into_iter().enumerate() {
        put(&mut b, i * 4, n);
    }
    b[24..70].fill(b'x');
    put(&mut b, 71, 1);
    put(&mut b, 75, 1);
    put(&mut b, GROUP_START - 4, 20);
    for (i, rect) in GROUPS.iter().enumerate() {
        for (k, &n) in rect.iter().enumerate() {
            put(&mut b, GROUP_START + 20 * i + 4 * k, n as u32);
        }
        // Def17 is absent. Group 16 alone asks for Def15 at its origin.
        wall(
            &mut b,
            rect[0],
            rect[1],
            if i == 16 { 0xc01 } else { 0xe01 },
        );
    }
    // A blank removes Def15 from the origin. A stamp puts it one row south.
    // Remaining encoded-63 walls keep the previous words without a spawn.
    for y in 100..103 {
        for x in 5..9 {
            wall(&mut b, x, y, 0x3f01);
        }
    }
    wall(&mut b, 5, 100, 0);
    wall(&mut b, 5, 101, 0xc01);
    b
}
fn tables() -> (Vec<u8>, Vec<u8>) {
    let mut sub = vec![0; 4 + 348 * 34];
    put(&mut sub, 0, 34);
    for i in 0..34 {
        put(&mut sub, 4 + 348 * i, i as u32);
    }
    let r = 4 + 3 * 348;
    let name = b"Act1/Outdoors/BorderBorder.ds1";
    sub[r + 4..r + 4 + name.len()].copy_from_slice(name);
    put(&mut sub, r + 0x44, 2);
    put(&mut sub, r + 0x4c, 1);
    let mut prest = vec![0; 4 + 16 * 432];
    put(&mut prest, 0, 16);
    let r = 4 + 15 * 432;
    for (off, n) in [(0, 15), (0x28, 8), (0x2c, 8)] {
        put(&mut prest, r + off, n);
    }
    let name = b"Act1/Outdoors/Bord12.ds1";
    prest[r + 0x44..r + 0x44 + name.len()].copy_from_slice(name);
    (sub, prest)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn a_second_origin_consumes_the_first_hit_and_a_late_error_rolls_back_both() {
    use BorderAction::{Blank, Keep, Stamp};
    let mut data = installed();
    let mut b = diag(&mut data);
    commit_transition(&mut b, &mut data);
    let (old, saved) = (terrain(&b), controls(&b));
    assert_eq!(old.preset[3 + 3 * 12], 7);
    for (fault, reason) in [
        ("group 19", "unqualified BorderBorder group layout"),
        ("template winner", "BorderBorder DS1 layout"),
        ("table winner", "dispatch"),
        ("BordType one", "border settings"),
        ("stamp declaration", "physical slot zero"),
        ("preset winner", "LvlPrest winner"),
    ] {
        let mut ds = authored_template();
        let (mut sub, mut prest) = tables();
        match fault {
            "group 19" => put(&mut ds, GROUP_START + 19 * 20 + 4, 22),
            "BordType one" => put(&mut sub, 4 + 3 * 348 + 0x44, 1),
            "stamp declaration" => prest[4 + 15 * 432 + 0x44] = b'Z',
            _ => {}
        }
        let (mut base, mut patch): (Vec<(&str, &[u8])>, Vec<(&str, &[u8])>) =
            (vec![("fixture", b"base")], Vec::new());
        if fault == "template winner" {
            patch.push((DS1, &ds));
        } else {
            base.push((DS1, &ds));
        }
        if fault == "table winner" {
            base.push((SUB, &sub));
        } else {
            patch.push((SUB, &sub));
        }
        if fault == "preset winner" {
            base.push((PREST, &prest));
        } else {
            patch.push((PREST, &prest));
        }
        let (_dir, mut bad) = archives(&base, &patch);
        let err = b.apply_border_border(&mut bad).unwrap_err();
        assert!(err.to_string().contains(reason), "{fault}: {err}");
        assert!(b.border_border_result().is_none());
        assert_eq!(terrain(&b), old, "{fault}");
        assert_eq!(controls(&b), saved, "{fault}");
    }
    let ds = authored_template();
    let (sub, prest) = tables();
    let (_dir, mut good) = archives(&[(DS1, &ds)], &[(SUB, &sub), (PREST, &prest)]);
    let result = b.apply_border_border(&mut good).unwrap();
    assert_eq!(result.groups.len(), 20);
    for (i, g) in result.groups.iter().enumerate() {
        assert_eq!(
            g.hits.len() + g.rejections.len(),
            g.order.len(),
            "group {i}"
        );
        if i != 16 {
            assert!(g.hits.is_empty());
        }
    }
    let g = &result.groups[16];
    assert_eq!(g.order.len(), 45);
    assert_eq!(g.hits.len(), 2);
    assert_eq!(g.end_seed, Seed::from_words(1466494461, 868600379));
    for (k, (&[x, y], h)) in [[3, 2], [3, 3]].iter().zip(&g.hits).enumerate() {
        assert_eq!(g.order[[28, 30][k]], [x, y]);
        assert_eq!((h.origin, h.variant), ([x, y], 0));
        assert_eq!(h.callbacks.len(), 12);
        for (j, c) in h.callbacks.iter().enumerate() {
            assert_eq!(
                [c.words[0], c.words[1]],
                [x + (j % 4) as u32, y + (j / 4) as u32]
            );
            match j {
                0 => assert_eq!((c.action, c.words), (Blank, [x, y, 15, 513, 0, 256])),
                4 => assert_eq!(
                    (c.action, c.words),
                    (Stamp, [x, y + 1, [7, 14][k], 513, 15, 513])
                ),
                _ => {
                    assert_eq!(c.action, Keep);
                    assert_eq!(c.words[2..4], c.words[4..6]);
                }
            }
        }
    }
    let mut expected = old;
    for y in [2, 3] {
        expected.preset[12 * y + 3] = 0;
        expected.outdoor[12 * y + 3] = 256;
    }
    expected.preset[4 * 12 + 3] = 15;
    expected.outdoor[4 * 12 + 3] = 513;
    expected.writes.extend([[3, 3, 15, 0], [3, 4, 15, 0]]);
    expected.seed = Seed::from_words(414397229, 1217714466);
    assert_eq!(terrain(&b), expected);
    assert_eq!(controls(&b), saved);
}
