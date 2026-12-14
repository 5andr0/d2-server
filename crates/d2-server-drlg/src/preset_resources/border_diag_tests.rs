//! Installed LvlSub type 2 on the committed type-1 terrain.
use crate::{
    preset_resources::{
        act1_town::{
            cold_room::CommittedTownStart,
            moor_border::{self, PrimaryBorder},
        },
        fixtures::write_archive,
    },
    seed::Seed,
};
use crate::data_source::DataSource;
use std::path::PathBuf;

const GROUPS: [[usize; 5]; 8] = [
    [0, 15, 4, 4, 2],
    [0, 10, 4, 4, 2],
    [0, 5, 4, 4, 2],
    [0, 0, 4, 4, 2],
    [0, 32, 3, 3, 1],
    [0, 28, 3, 3, 1],
    [0, 24, 3, 3, 1],
    [0, 20, 3, 3, 1],
];
const ENDS: [[u32; 2]; 8] = [
    [663408825, 1636198836],
    [512205967, 299891299],
    [3164602230, 1344473783],
    [708536981, 483609434],
    [4258134290, 7075478],
    [393329885, 820626539],
    [3648991174, 369228563],
    [479282261, 757144072],
];
const COUNTS: [usize; 8] = [36, 36, 36, 36, 50, 50, 22, 50];
// Full shuffled order in X-fastest lattice indices. Each group keeps its unvisited suffix.
const ORDER: [u8; 344] = [
    7, 35, 24, 11, 34, 30, 12, 8, 32, 2, 10, 3, 27, 17, 16, 15, 26, 22, 14, 13, 20, 21, 0, 33, 31,
    18, 28, 1, 6, 29, 9, 4, 5, 23, 19, 25, 20, 25, 4, 1, 5, 33, 19, 26, 30, 2, 10, 3, 12, 8, 0, 6,
    17, 16, 27, 7, 32, 29, 22, 13, 24, 21, 35, 18, 14, 9, 11, 31, 15, 34, 23, 28, 4, 18, 2, 34, 30,
    9, 6, 13, 12, 19, 26, 5, 35, 32, 28, 8, 23, 21, 31, 29, 20, 17, 10, 16, 24, 14, 33, 27, 3, 11,
    7, 25, 15, 22, 0, 1, 21, 32, 7, 11, 4, 12, 27, 5, 31, 13, 10, 17, 14, 15, 34, 19, 16, 30, 9, 8,
    3, 20, 0, 22, 24, 23, 26, 29, 28, 18, 35, 25, 1, 33, 2, 6, 42, 15, 11, 48, 16, 19, 29, 5, 8, 9,
    13, 32, 0, 4, 24, 41, 28, 44, 38, 43, 1, 26, 22, 2, 46, 34, 18, 20, 36, 31, 23, 17, 33, 30, 6,
    35, 27, 12, 10, 39, 14, 37, 45, 25, 21, 49, 40, 3, 7, 47, 33, 21, 12, 48, 9, 27, 18, 4, 7, 42,
    6, 30, 5, 13, 19, 14, 20, 17, 29, 23, 38, 49, 25, 2, 40, 1, 22, 41, 15, 39, 16, 34, 28, 35, 36,
    32, 45, 37, 46, 44, 3, 8, 10, 43, 11, 0, 26, 47, 24, 31, 1, 11, 2, 43, 4, 0, 6, 18, 8, 37, 33,
    13, 3, 25, 21, 28, 29, 24, 48, 15, 39, 30, 9, 49, 5, 7, 47, 27, 12, 23, 20, 45, 36, 14, 34, 44,
    16, 22, 10, 35, 40, 31, 19, 38, 41, 17, 46, 26, 32, 42, 19, 29, 25, 23, 4, 45, 43, 2, 8, 49,
    18, 0, 12, 13, 42, 41, 3, 1, 16, 6, 38, 35, 31, 11, 24, 7, 9, 14, 28, 17, 30, 46, 20, 36, 22,
    39, 48, 37, 21, 5, 10, 32, 27, 44, 40, 26, 15, 47, 33, 34,
];
// Failure tuples share [reason, local X, local Y, expected, observed]. The origin is the corresponding prefix of ORDER.
const DETAILS: [[u32; 5]; 71] = [
    [3, 1, 0, 0, 131585],
    [3, 3, 0, 0, 66049],
    [3, 2, 1, 0, 512],
    [1, 0, 1, 5, 0],
    [3, 1, 0, 0, 512],
    [3, 1, 0, 0, 513],
    [1, 0, 1, 5, 15],
    [3, 1, 0, 0, 66049],
    [3, 3, 0, 0, 513],
    [1, 0, 1, 5, 12],
    [3, 2, 0, 0, 512],
    [3, 2, 0, 0, 513],
    [3, 1, 1, 0, 512],
    [3, 0, 0, 0, 66049],
    [3, 0, 0, 0, 131585],
    [3, 0, 0, 0, 513],
    [3, 0, 1, 0, 512],
    [3, 2, 1, 0, 513],
    [3, 0, 1, 0, 513],
    [3, 0, 2, 0, 512],
    [1, 3, 1, 7, 0],
    [3, 0, 0, 0, 1],
    [3, 0, 0, 0, 512],
    [3, 1, 1, 0, 513],
    [1, 3, 0, 10, 6],
    [1, 1, 0, 6, 0],
    [1, 1, 0, 6, 52],
    [1, 1, 0, 6, 8],
    [1, 1, 0, 6, 5],
    [3, 0, 3, 0, 512],
    [1, 1, 0, 6, 12],
    [1, 1, 0, 6, 11],
    [1, 1, 0, 6, 7],
    [1, 1, 0, 6, 15],
    [1, 0, 0, 9, 15],
    [1, 0, 0, 9, 11],
    [1, 0, 0, 9, 6],
    [1, 0, 0, 9, 0],
    [1, 0, 0, 9, 8],
    [1, 0, 0, 9, 7],
    [1, 0, 0, 9, 13],
    [1, 0, 1, 5, 13],
    [1, 0, 0, 9, 12],
    [1, 0, 0, 9, 52],
    [1, 0, 0, 9, 5],
    [1, 0, 0, 5, 0],
    [1, 0, 0, 5, 6],
    [1, 0, 0, 5, 9],
    [1, 0, 0, 5, 12],
    [1, 0, 0, 5, 52],
    [1, 0, 0, 5, 14],
    [1, 0, 0, 5, 13],
    [1, 0, 0, 5, 8],
    [1, 0, 0, 5, 15],
    [1, 0, 0, 5, 7],
    [1, 0, 0, 5, 11],
    [1, 2, 0, 7, 15],
    [1, 2, 0, 7, 0],
    [1, 0, 2, 4, 0],
    [2, 2, 0, 0, 198145],
    [1, 2, 0, 7, 14],
    [2, 2, 1, 0, 198145],
    [1, 2, 1, 7, 14],
    [1, 2, 0, 10, 6],
    [1, 0, 0, 6, 0],
    [1, 0, 0, 6, 14],
    [1, 0, 0, 6, 9],
    [1, 0, 0, 6, 7],
    [1, 0, 0, 6, 15],
    [1, 0, 0, 6, 12],
    [1, 0, 0, 9, 14],
];
const FAILURES: [u8; 316] = [
    0, 1, 2, 3, 4, 5, 6, 5, 5, 5, 3, 7, 8, 1, 3, 9, 8, 5, 6, 9, 5, 5, 7, 10, 5, 8, 11, 0, 7, 5, 3,
    0, 5, 5, 11, 3, 5, 12, 13, 13, 14, 15, 11, 16, 15, 14, 17, 15, 18, 14, 15, 15, 19, 20, 21, 13,
    15, 5, 15, 18, 15, 15, 22, 21, 18, 15, 23, 15, 18, 4, 15, 11, 24, 25, 24, 26, 27, 25, 24, 25,
    25, 25, 25, 24, 25, 28, 25, 29, 30, 30, 31, 32, 33, 25, 25, 25, 25, 25, 25, 25, 24, 25, 24, 25,
    25, 33, 24, 24, 34, 35, 36, 37, 36, 37, 37, 36, 38, 37, 37, 37, 37, 37, 37, 37, 37, 39, 40, 36,
    36, 37, 41, 42, 42, 34, 37, 37, 37, 37, 43, 37, 36, 44, 36, 36, 45, 45, 45, 45, 45, 45, 45, 46,
    46, 46, 45, 45, 47, 46, 48, 45, 45, 46, 49, 50, 46, 48, 45, 46, 51, 52, 45, 45, 10, 45, 53, 45,
    54, 45, 46, 55, 45, 45, 51, 45, 45, 45, 46, 53, 45, 45, 45, 46, 46, 45, 15, 56, 57, 57, 15, 57,
    57, 13, 13, 5, 15, 21, 14, 57, 58, 57, 21, 57, 58, 15, 22, 59, 15, 14, 21, 13, 5, 60, 57, 61,
    57, 15, 57, 15, 15, 5, 15, 4, 15, 15, 15, 14, 15, 15, 57, 15, 15, 57, 15, 62, 63, 64, 63, 65,
    63, 66, 63, 64, 63, 64, 67, 64, 63, 68, 64, 64, 64, 69, 64, 64, 64, 64, 37, 37, 34, 34, 36, 36,
    70, 36, 36, 37, 37, 41, 37, 37, 37, 37, 36, 36, 37, 36, 43, 35, 37, 37, 42, 36, 36, 37, 37, 37,
    37, 40, 37, 44, 37, 37, 37, 37, 37, 36, 40, 37, 37, 36, 37, 42, 37, 37, 39, 38,
];
const CALLBACKS: [[u32; 6]; 9] = [
    [9, 0, 6, 513, 6, 513],
    [10, 0, 6, 66049, 10, 513],
    [11, 0, 10, 513, 0, 256],
    [9, 1, 0, 0, 0, 0],
    [10, 1, 0, 0, 14, 513],
    [11, 1, 7, 66049, 10, 513],
    [9, 2, 0, 0, 0, 0],
    [10, 2, 0, 0, 0, 0],
    [11, 2, 7, 513, 7, 513],
];
const PRESET: [u32; 84] = [
    9, 6, 6, 6, 6, 6, 6, 6, 6, 6, 10, 0, 13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 14, 10, 0, 0, 0, 15, 12,
    15, 12, 0, 0, 0, 0, 7, 0, 0, 0, 7, 8, 11, 5, 0, 52, 0, 0, 7, 0, 0, 0, 14, 6, 6, 13, 0, 0, 0, 0,
    7, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 8, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 11,
];
const OUTDOOR: [u32; 84] = [
    513, 66049, 131585, 513, 66049, 131585, 513, 66049, 131585, 513, 513, 256, 513, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 513, 513, 1, 0, 0, 513, 513, 513, 513, 0, 0, 0, 0, 513, 1, 0, 0, 513, 513, 513,
    513, 0, 512, 0, 0, 66049, 1, 0, 0, 513, 513, 513, 513, 0, 0, 0, 0, 198145, 513, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 513, 513, 66049, 513, 131585, 66049, 513, 131585, 66049, 513, 131585, 66049,
    513,
];

fn installed() -> DataSource {
    let path =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}
fn corner(data: &mut DataSource) -> PrimaryBorder {
    let start = CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    };
    let mut border = moor_border::load(data, start, 3, 0).unwrap();
    border.first_border_cliffs_group(data).unwrap();
    for _ in 1..15 {
        border.advance_border_cliffs_group().unwrap();
    }
    border.first_corner_fill(data).unwrap();
    border
}

#[derive(Debug, PartialEq, Eq)]
struct Controls {
    dims: [usize; 2],
    vertices: Vec<[u32; 3]>,
    vis: [i32; 8],
    warp: [i32; 8],
    orth: [i32; 2],
    link: Vec<u32>,
    misc: Vec<u32>,
    cycles: Vec<[u32; 3]>,
    flags: u32,
    cliffs: Vec<Vec<[u32; 7]>>,
    middle_group: [usize; 6],
    middle_order: Vec<[u32; 2]>,
    middle_rejections: Vec<[u32; 7]>,
    middle_callbacks: Vec<[u32; 6]>,
    middle_hit: [u32; 3],
}
fn controls(border: &PrimaryBorder) -> Controls {
    let cliffs = border.border_cliffs_progress().unwrap();
    assert_eq!(cliffs.next_group(), 15);
    let mid = border.border_middle_result().unwrap();
    Controls {
        dims: border.dimensions(),
        vertices: border.vertices().to_vec(),
        vis: *border.vis(),
        warp: *border.warp(),
        orth: border.orth_levels(),
        link: border.link().to_vec(),
        misc: border.misc().to_vec(),
        cycles: border.cycles().to_vec(),
        flags: border.wilderness_flags(),
        cliffs: (0..15)
            .map(|i| cliffs.rejections_for(i).unwrap().to_vec())
            .collect(),
        middle_group: [
            mid.group_index,
            mid.group.origin[0],
            mid.group.origin[1],
            mid.group.size[0],
            mid.group.size[1],
            mid.group.variants,
        ],
        middle_order: mid.order.clone(),
        middle_rejections: mid.rejections.clone(),
        middle_callbacks: mid.callbacks.clone(),
        middle_hit: [mid.origin[0], mid.origin[1], mid.variant],
    }
}

fn check_installed_groups(border: &PrimaryBorder) {
    let result = border.border_diag_result().unwrap();
    assert_eq!(result.groups.len(), 8);
    let (mut order_pos, mut fail_pos) = (0, 0);
    for (i, g) in result.groups.iter().enumerate() {
        let [x, y, w, h, variants] = GROUPS[i];
        assert_eq!(
            (g.group.origin, g.group.size, g.group.variants),
            ([x, y], [w, h], variants)
        );
        let cols = 13 - w;
        let n = cols * (8 - h);
        let order: Vec<_> = ORDER[order_pos..order_pos + n]
            .iter()
            .map(|&v| {
                let p = usize::from(v);
                [(p % cols) as u32, (p / cols) as u32]
            })
            .collect();
        assert_eq!(g.order, order, "group {i} order");
        assert_eq!(g.rejections.len(), COUNTS[i]);
        for (k, r) in g.rejections.iter().enumerate() {
            let [why, dx, dy, want, seen] = DETAILS[usize::from(FAILURES[fail_pos + k])];
            assert_eq!(
                *r,
                [order[k][0], order[k][1], why, dx, dy, want, seen],
                "group {i}, candidate {k}"
            );
        }
        let [lo, hi] = ENDS[i];
        assert_eq!(g.end_seed, Seed::from_words(lo, hi));
        if i == 6 {
            let hit = g.hit.as_ref().unwrap();
            assert_eq!(order[22], [9, 0]);
            assert_eq!(hit.origin, order[22]);
            assert_eq!(hit.variant, 0);
            assert_eq!(hit.callbacks.as_slice(), &CALLBACKS);
        } else {
            assert!(g.hit.is_none(), "group {i}");
        }
        order_pos += n;
        fail_pos += COUNTS[i];
    }
    assert_eq!((order_pos, fail_pos), (344, 316));
}

fn check_result(border: &PrimaryBorder, writes: &[[u32; 4]], saved: &Controls) {
    assert_eq!(border.preset(), &PRESET);
    assert_eq!(border.outdoor(), &OUTDOOR);
    let (old, stamps) = border.writes().split_at(writes.len());
    assert_eq!(old, writes);
    // The first and last stamps were real calls with identical old and new values.
    assert_eq!(
        stamps,
        &[
            [9, 0, 6, 0],
            [10, 0, 10, 0],
            [10, 1, 14, 0],
            [11, 1, 10, 0],
            [11, 2, 7, 0]
        ]
    );
    assert_eq!(controls(border), *saved);
    assert_eq!(
        border.level_seed(),
        &Seed::from_words(0x1c91_4455, 0x2d21_1a08)
    );
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn type_two_runs_all_eight_groups_and_caches_the_result_after_group_seven() {
    let mut data = installed();
    let mut border = corner(&mut data);
    let seed = border.level_seed().clone();
    assert!(border.apply_border_diag(&mut data).is_err());
    assert_eq!(border.level_seed(), &seed);
    assert!(border.border_diag_result().is_none());
    border.apply_border_middle(&mut data).unwrap();
    let saved = controls(&border);
    let writes = border.writes().to_vec();
    assert_eq!(writes.len(), 50);
    assert_eq!(saved.cycles.len(), 11);
    assert_eq!(saved.flags, 0x450);
    assert_eq!(
        border.level_seed(),
        &Seed::from_words(0x8194_4ce4, 0x3d1e_756c)
    );
    let before = border
        .preset()
        .iter()
        .copied()
        .zip(border.outdoor().iter().copied())
        .collect::<Vec<_>>();
    border.apply_border_diag(&mut data).unwrap();
    check_installed_groups(&border);
    check_result(&border, &writes, &saved);
    let delta: Vec<_> = (0..84)
        .filter_map(|i| {
            let (p, o) = before[i];
            let (np, no) = (border.preset()[i], border.outdoor()[i]);
            ((p, o) != (np, no)).then_some([(i % 12) as u32, (i / 12) as u32, p, o, np, no])
        })
        .collect();
    assert_eq!(
        delta.as_slice(),
        &[CALLBACKS[1], CALLBACKS[2], CALLBACKS[4], CALLBACKS[5]]
    );
    let (_dir, mut empty) = archives(&[("fixture", b"no type-2 tables")], &[]);
    border.apply_border_middle(&mut empty).unwrap();
    assert_eq!(border.first_corner_fill(&mut empty).unwrap(), [8, 3, 52, 0]);
    border.advance_border_cliffs_group().unwrap();
    border.apply_border_diag(&mut empty).unwrap();
    check_installed_groups(&border);
    check_result(&border, &writes, &saved);
}

#[test]
fn no_group_selector_and_one_bound_one_draw_account_for_all_689_draws() {
    let mut seed = Seed::from_words(0x8194_4ce4, 0x3d1e_756c);
    let mut k = 0;
    let mut draws = 0;
    for (i, [_, _, w, h, _]) in GROUPS.into_iter().enumerate() {
        let n = (13 - w) * (8 - h);
        let mut order: Vec<_> = (0..n as u8).collect();
        for _ in 0..n {
            let a = seed.draw_below(n as i32) as usize;
            let b = seed.draw_below(n as i32) as usize;
            order.swap(a, b);
        }
        draws += 2 * n;
        assert_eq!(order.as_slice(), &ORDER[k..k + n]);
        k += n;
        if i == 6 {
            assert_eq!(seed, Seed::from_words(0x34c3_c0cf, 0x4c4d_607b));
            assert_eq!(seed.draw_below(1), 0);
            draws += 1;
        }
        let [lo, hi] = ENDS[i];
        assert_eq!(seed, Seed::from_words(lo, hi));
    }
    assert_eq!((draws, k), (689, 344));
}

const SUB: &str = r"data\global\excel\lvlsub.bin";
const PREST: &str = r"data\global\excel\lvlprest.bin";
const DS1: &str = r"data\global\tiles\Act1\Outdoors\BorderCorner.ds1";
fn put(out: &mut [u8], off: usize, n: u32) {
    out[off..off + 4].copy_from_slice(&n.to_le_bytes());
}
fn archives(
    base: &[(&str, &[u8])],
    patch: &[(&str, &[u8])],
) -> (tempfile::TempDir, DataSource) {
    let dir = tempfile::tempdir().unwrap();
    write_archive(dir.path().join("d2data.mpq"), base);
    if !patch.is_empty() {
        write_archive(dir.path().join("Patch_D2.mpq"), patch);
    }
    let data = DataSource::open_legacy(dir.path(), false).unwrap();
    (dir, data)
}
fn sub_table() -> Vec<u8> {
    let mut b = vec![0; 4 + 348 * 34];
    put(&mut b, 0, 34);
    for i in 0..34 {
        put(&mut b, 4 + 348 * i, i as u32);
    }
    let r = 4 + 2 * 348;
    let file = b"Act1/Outdoors/BorderCorner.ds1";
    b[r + 4..r + 4 + file.len()].copy_from_slice(file);
    put(&mut b, r + 0x44, 1);
    put(&mut b, r + 0x4c, 1);
    b
}
fn explicit_rows() -> Vec<u8> {
    let mut b = vec![0; 4 + 15 * 432];
    put(&mut b, 0, 15);
    for def in [6, 7, 10, 14] {
        let r = 4 + def * 432;
        for (off, n) in [(0, def as u32), (0x28, 8), (0x2c, 8)] {
            put(&mut b, r + off, n);
        }
        let name = format!("Act1/Outdoors/Bord{}.ds1", def - 3);
        b[r + 0x44..r + 0x44 + name.len()].copy_from_slice(name.as_bytes());
    }
    b
}
const WALL: usize = 79;
const FLOOR: usize = WALL + 2 * 14 * 35 * 4;
const GROUP_START: usize = WALL + 5 * 14 * 35 * 4 + 8;
fn cell(at: usize, x: usize, y: usize) -> usize {
    at + 4 * (14 * y + x)
}
fn authored_template() -> Vec<u8> {
    let mut b = vec![0; GROUP_START + 8 * 20 + 4];
    for (i, n) in [17, 13, 34, 0, 2, 1].into_iter().enumerate() {
        put(&mut b, 4 * i, n);
    }
    b[24..70].fill(b'x');
    put(&mut b, 71, 1);
    put(&mut b, 75, 1);
    put(&mut b, GROUP_START - 4, 8);
    for (i, rect) in GROUPS.iter().enumerate() {
        for (j, &n) in rect.iter().enumerate() {
            put(&mut b, GROUP_START + 20 * i + 4 * j, n as u32);
        }
        match i {
            // The one Def 10 in the input lies at (11,0), uniquely selecting (9,0).
            6 => put(&mut b, cell(WALL, 2, 24), 0x701),
            // Observe the group-6 stamp at (10,0) while rejecting origin (9,0).
            7 => put(&mut b, cell(WALL, 1, 20), 0xe01),
            _ => put(&mut b, cell(WALL, 0, rect[1]), 0xe01),
        }
    }
    for [x, y, _, _, def, outdoor] in CALLBACKS {
        let (sx, sy) = (4 + (x - 9) as usize, 24 + y as usize);
        if def != 0 {
            put(&mut b, cell(WALL, sx, sy), 1 + ((def - 3) << 8));
        } else if outdoor == 0 {
            put(&mut b, cell(FLOOR, sx, sy), 2);
        }
    }
    b
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn group_seven_sees_staged_stamps_and_a_late_failure_preserves_type_one() {
    let mut installed = installed();
    let mut border = corner(&mut installed);
    border.apply_border_middle(&mut installed).unwrap();
    let saved = controls(&border);
    let old = (
        border.preset().to_vec(),
        border.outdoor().to_vec(),
        border.writes().to_vec(),
    );
    for (fault, reason) in [
        ("late group", "unqualified BorderDiag group layout"),
        ("late row", "BorderDiag replacement footprint or row"),
        ("late slot", "BorderDiag physical slot zero"),
        ("template winner", "installed BorderCorner DS1 layout"),
        ("table winner", "LvlSub type-two dispatch"),
        ("preset table winner", "BorderDiag LvlPrest winner"),
        ("unused alias", "bordercorner.ds1"),
        ("wrong dispatch", "LvlSub type-two dispatch"),
        ("wrong BordType", "LvlSub type-two border settings"),
    ] {
        let (mut ds, mut sub, mut prest) = (authored_template(), sub_table(), explicit_rows());
        match fault {
            "late group" => put(&mut ds, GROUP_START + 7 * 20 + 4, 19),
            "late row" => put(&mut prest, 4 + 7 * 432 + 0x2c, 16),
            "late slot" => prest[4 + 7 * 432 + 0x44] = b'Z',
            "wrong dispatch" => put(&mut sub, 4 + 348 * 33, 2),
            "wrong BordType" => put(&mut sub, 4 + 348 * 2 + 0x44, 0),
            _ => {}
        }
        let alias = r"data\global\tiles\Act1\Outdoors\BorderDiag.ds1";
        let mut base = vec![(
            if fault == "unused alias" { alias } else { DS1 },
            ds.as_slice(),
        )];
        let mut patch = Vec::new();
        if fault == "preset table winner" {
            base.push((PREST, prest.as_slice()));
        } else {
            patch.push((PREST, prest.as_slice()));
        }
        if fault == "table winner" {
            base.push((SUB, &sub));
        } else {
            patch.push((SUB, &sub));
        }
        if fault == "template winner" {
            patch.push((DS1, &ds));
        }
        let (_dir, mut bad) = archives(&base, &patch);
        let err = border.apply_border_diag(&mut bad).unwrap_err();
        assert!(
            err.to_string()
                .to_ascii_lowercase()
                .contains(&reason.to_ascii_lowercase()),
            "{fault}: {err}"
        );
        assert!(border.border_diag_result().is_none(), "{fault}");
        assert_eq!(
            border.level_seed(),
            &Seed::from_words(0x8194_4ce4, 0x3d1e_756c),
            "{fault}"
        );
        assert_eq!(border.preset(), old.0.as_slice(), "{fault}");
        assert_eq!(border.outdoor(), old.1.as_slice(), "{fault}");
        assert_eq!(border.writes(), old.2.as_slice(), "{fault}");
        assert_eq!(controls(&border), saved, "{fault}");
    }
    let (ds, sub, prest) = (authored_template(), sub_table(), explicit_rows());
    let (_dir, mut good) = archives(&[(DS1, &ds)], &[(SUB, &sub), (PREST, &prest)]);
    let result = border.apply_border_diag(&mut good).unwrap();
    assert_eq!(
        result.groups[6].hit.as_ref().unwrap().callbacks.as_slice(),
        &CALLBACKS
    );
    let last = &result.groups[7];
    let position = last.order.iter().position(|&xy| xy == [9, 0]).unwrap();
    assert_eq!(last.rejections[position], [9, 0, 1, 1, 0, 17, 10]);
    assert_eq!(old.0[10], 6);
    check_result(&border, &old.2, &saved);
}
