//! Installed Act I type-0 continuation through the first terrain-changing corner call.
use crate::{
    ds1_header::Ds1Plane,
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

// DS1 X, Y, width, height, variants. Indices below use each group's own candidate row width.
const GROUPS: [[usize; 5]; 15] = [
    [0, 60, 5, 5, 5],
    [0, 45, 5, 5, 5],
    [0, 30, 5, 5, 7],
    [0, 15, 5, 5, 5],
    [0, 0, 5, 5, 5],
    [0, 66, 4, 4, 3],
    [0, 51, 4, 4, 3],
    [0, 36, 4, 4, 3],
    [0, 21, 4, 4, 3],
    [0, 6, 4, 4, 3],
    [0, 71, 3, 3, 1],
    [0, 56, 3, 3, 1],
    [0, 41, 3, 3, 1],
    [0, 26, 3, 3, 1],
    [0, 11, 3, 3, 1],
];
const REQUIRED: [u32; 15] = [17, 20, 19, 21, 16, 17, 20, 19, 21, 16, 17, 20, 19, 21, 16];
const END: [[u32; 2]; 15] = [
    [0xa939cce3, 0x3ccab998],
    [0xe9268cbc, 0x0855aa0e],
    [0xb80f723c, 0x51d8947f],
    [0x95da7f07, 0x14e2cfc9],
    [0x73b3437e, 0x0260e9b3],
    [0xd3f9cea1, 0x3fac54a4],
    [0x1ef12f8d, 0x297358a5],
    [0xa5a35887, 0x0f4b93cb],
    [0x1b0db050, 0x345d53d6],
    [0x59b572d1, 0x37ccc2c5],
    [0x9a7f07f4, 0x160d4e2c],
    [0x3dbca7c9, 0x23f87364],
    [0x6db9be61, 0x26161a57],
    [0xe732a5e7, 0x2a0a7210],
    [0x34458fd1, 0x417e0aa7],
];
// The union of eligible origins across all groups is ten columns by five rows.
const OBSERVED: [[u32; 10]; 5] = [
    [9, 6, 6, 6, 6, 6, 6, 6, 6, 6],
    [13, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];
const ORDER: [u8; 550] = [
    21, 17, 10, 22, 19, 1, 7, 6, 13, 15, 18, 0, 8, 12, 3, 14, 16, 4, 2, 5, 23, 9, 11, 20, 9, 19, 3,
    14, 21, 11, 0, 4, 15, 20, 12, 2, 22, 13, 1, 10, 23, 5, 18, 17, 8, 7, 16, 6, 12, 13, 2, 21, 16,
    1, 15, 4, 14, 9, 3, 8, 0, 6, 22, 17, 5, 7, 18, 10, 23, 19, 20, 11, 7, 17, 2, 6, 4, 10, 1, 18,
    8, 16, 23, 21, 3, 14, 9, 12, 20, 0, 5, 15, 11, 19, 13, 22, 0, 15, 23, 16, 7, 8, 19, 4, 11, 9,
    2, 22, 6, 5, 12, 3, 13, 14, 17, 10, 20, 18, 21, 1, 27, 9, 16, 22, 26, 1, 35, 5, 15, 3, 10, 32,
    12, 33, 30, 21, 34, 4, 19, 31, 20, 0, 17, 28, 29, 25, 18, 13, 2, 24, 23, 6, 11, 8, 7, 14, 23,
    21, 25, 11, 13, 26, 7, 27, 6, 34, 28, 18, 15, 4, 1, 20, 16, 8, 12, 14, 29, 32, 31, 5, 2, 9, 33,
    3, 10, 35, 0, 22, 19, 17, 30, 24, 32, 16, 35, 33, 29, 5, 20, 4, 8, 25, 14, 28, 31, 2, 10, 18,
    9, 23, 15, 26, 6, 22, 21, 34, 19, 24, 17, 27, 30, 11, 13, 3, 1, 12, 0, 7, 0, 12, 7, 14, 31, 8,
    20, 15, 26, 13, 19, 35, 2, 11, 6, 33, 34, 23, 18, 32, 9, 25, 28, 22, 4, 30, 24, 27, 1, 21, 29,
    16, 17, 5, 10, 3, 11, 13, 3, 17, 4, 0, 1, 29, 7, 19, 10, 18, 34, 27, 14, 15, 2, 20, 6, 25, 16,
    8, 22, 23, 21, 31, 26, 5, 9, 12, 30, 28, 32, 35, 33, 24, 17, 4, 11, 8, 45, 36, 12, 33, 42, 14,
    13, 5, 27, 40, 21, 15, 28, 0, 19, 7, 30, 48, 23, 37, 10, 25, 26, 34, 3, 29, 20, 6, 24, 31, 16,
    46, 41, 9, 35, 39, 32, 1, 18, 44, 2, 43, 38, 47, 49, 22, 30, 1, 27, 32, 40, 11, 6, 2, 0, 23,
    14, 34, 12, 13, 5, 8, 46, 7, 18, 10, 4, 22, 17, 36, 42, 47, 43, 38, 33, 49, 31, 48, 16, 3, 28,
    25, 37, 26, 45, 15, 39, 41, 9, 24, 35, 19, 44, 20, 21, 29, 1, 29, 26, 32, 40, 21, 35, 43, 9,
    10, 22, 11, 46, 38, 14, 2, 28, 33, 0, 18, 4, 5, 3, 13, 45, 23, 15, 27, 30, 24, 16, 31, 17, 6,
    34, 49, 36, 25, 8, 20, 41, 12, 7, 48, 44, 39, 19, 47, 42, 37, 45, 21, 7, 33, 11, 20, 22, 6, 8,
    29, 4, 1, 13, 16, 42, 14, 19, 38, 5, 46, 17, 36, 31, 34, 24, 0, 39, 27, 18, 25, 44, 23, 26, 10,
    9, 35, 49, 37, 2, 32, 40, 41, 30, 43, 15, 3, 12, 47, 48, 28, 49, 15, 29, 44, 40, 12, 5, 48, 19,
    4, 10, 20, 23, 39, 14, 28, 3, 17, 33, 13, 32, 8, 2, 1, 45, 6, 26, 37, 43, 16, 30, 38, 31, 11,
    34, 18, 42, 27, 9, 41, 36, 35, 24, 25, 22, 46, 21, 47, 7, 0,
];

fn installed() -> DataSource {
    let dir =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&dir, false).unwrap()
}

fn primary(data: &mut DataSource) -> PrimaryBorder {
    let start = CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    };
    moor_border::load(data, start, 3, 0).unwrap()
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Terrain {
    preset: Vec<u32>,
    link: Vec<u32>,
    outdoor: Vec<u32>,
    misc: Vec<u32>,
    writes: Vec<[u32; 4]>,
    cycles: Vec<[u32; 3]>,
}

fn terrain(border: &PrimaryBorder) -> Terrain {
    Terrain {
        preset: border.preset().to_vec(),
        link: border.link().to_vec(),
        outdoor: border.outdoor().to_vec(),
        misc: border.misc().to_vec(),
        writes: border.writes().to_vec(),
        cycles: border.cycles().to_vec(),
    }
}

fn expected_histories(primary: &[u32]) -> Vec<Vec<[u32; 7]>> {
    let mut order = ORDER.as_slice();
    let mut histories = Vec::new();
    for (group, [_, _, width, height, _]) in GROUPS.into_iter().enumerate() {
        let cols = 12 - width + 1;
        let (here, rest) = order.split_at(cols * (7 - height + 1));
        let failures = here
            .iter()
            .map(|&index| {
                let index = usize::from(index);
                let (x, y) = (index % cols, index / cols);
                let observed = OBSERVED[y][x];
                assert_eq!(primary[12 * y + x], observed);
                assert_ne!(observed, REQUIRED[group]);
                [x as u32, y as u32, 1, 0, 0, REQUIRED[group], observed]
            })
            .collect();
        histories.push(failures);
        order = rest;
    }
    assert!(order.is_empty());
    histories
}

fn assert_history(border: &PrimaryBorder, cursor: usize, gold: &[Vec<[u32; 7]>]) {
    let progress = border.border_cliffs_progress().unwrap();
    assert_eq!(progress.next_group(), cursor);
    for (index, want) in gold.iter().enumerate().take(cursor) {
        assert_eq!(
            progress.rejections_for(index),
            Some(want.as_slice()),
            "group {index}"
        );
    }
    assert_eq!(progress.rejections_for(cursor), None);
    assert_eq!(progress.rejections(), gold[cursor - 1].as_slice());
    let last = progress.group();
    let [x, y, w, h, variants] = GROUPS[cursor - 1];
    assert_eq!(
        (last.origin, last.size, last.variants),
        ([x, y], [w, h], variants)
    );
}

fn end_at(index: usize) -> Seed {
    let [low, high] = END[index];
    Seed::from_words(low, high)
}

fn put(out: &mut [u8], at: usize, word: u32) {
    out[at..at + 4].copy_from_slice(&word.to_le_bytes());
}

fn archive(base: &[(&str, &[u8])], patch: &[(&str, &[u8])]) -> (tempfile::TempDir, DataSource) {
    let dir = tempfile::tempdir().unwrap();
    write_archive(dir.path().join("d2data.mpq"), base);
    if !patch.is_empty() {
        write_archive(dir.path().join("Patch_D2.mpq"), patch);
    }
    let data = DataSource::open_legacy(dir.path(), false).unwrap();
    (dir, data)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn committed_groups_resume_in_order_and_first_corner_changes_one_cell() {
    let mut data = installed();
    let mut border = primary(&mut data);
    let primary = terrain(&border);
    let gold = expected_histories(&primary.preset);
    let initial = Seed::from_words(0x03a5_b35f, 0x2a07_f206);
    assert_eq!(border.level_seed(), &initial);
    assert_eq!(border.wilderness_flags(), 0x410);
    assert_eq!(primary.cycles.len(), 10);
    assert_eq!(primary.writes.len(), 37);
    assert!(border.advance_border_cliffs_group().is_err());
    assert!(border.first_corner_fill(&mut data).is_err());
    assert!(border.border_cliffs_progress().is_none());
    assert_eq!(border.level_seed(), &initial);
    let mut count = 0;
    for i in 0..15 {
        if i == 0 {
            border.first_border_cliffs_group(&mut data).unwrap();
        } else {
            border.advance_border_cliffs_group().unwrap();
        }
        assert_history(&border, i + 1, &gold);
        assert_eq!(border.level_seed(), &end_at(i));
        assert_eq!(terrain(&border), primary);
        assert_eq!(border.wilderness_flags(), 0x410);
        count += gold[i].len();
        if i == 6 {
            let progress = border.border_cliffs_progress().unwrap();
            let grid = progress.template();
            assert_eq!(grid.cell(Ds1Plane::Wall(0), 0, 51), Ok(0x0300_1181));
            // Four cells per row would address flat index 204, i.e. (16,4) at pitch 47.
            assert_eq!(grid.cell(Ds1Plane::Wall(0), 16, 4), Ok(0x0300_3f81));
            assert!(border.first_corner_fill(&mut data).is_err());
            assert_history(&border, 7, &gold);
            assert_eq!(border.level_seed(), &end_at(6));
        }
    }
    assert_eq!(count, 550);
    border.advance_border_cliffs_group().unwrap();
    assert_history(&border, 15, &gold);
    assert_eq!(border.level_seed(), &end_at(14));
    assert_eq!(terrain(&border), primary);
    assert_eq!(border.wilderness_flags(), 0x410);

    const LVLPREST: &str = r"data\global\excel\lvlprest.bin";
    // Each change starts with a valid authored Def 52 declaration.
    for (name, offset, value, wrong_winner) in [
        ("Files", 0x40, 3, false),
        ("extent", 0x28, 16, false),
        ("identity", 0, 51, false),
        ("expansion", 0x20, 1, false),
        ("level", 4, 2, false),
        ("declaration", 0x44, u32::from_le_bytes(*b"Act2"), false),
        ("overlay", 0, 52, true),
    ] {
        let mut rows = vec![0; 4 + 53 * 0x1b0];
        put(&mut rows, 0, 53);
        let row = 4 + 52 * 0x1b0;
        for (off, n) in [(0, 52), (0x28, 8), (0x2c, 8), (0x40, 2)] {
            put(&mut rows, row + off, n);
        }
        let filename = b"Act1/Caves/DenEnt.ds1";
        rows[row + 0x44..row + 0x44 + filename.len()].copy_from_slice(filename);
        put(&mut rows, row + offset, value);
        let members = [(LVLPREST, rows.as_slice())];
        let (_dir, mut bad) = if wrong_winner {
            archive(&members, &[])
        } else {
            archive(&[("fixture", b"fixture base")], &members)
        };
        let error = border.first_corner_fill(&mut bad).unwrap_err();
        let reason = if name == "declaration" {
            "unqualified Blood Moor cave entrance declaration"
        } else {
            "unqualified Blood Moor cave entrance preset"
        };
        assert!(error.to_string().contains(reason), "{name}: {error}");
        assert_eq!(terrain(&border), primary, "{name}");
        assert_eq!(border.wilderness_flags(), 0x410, "{name}");
        assert_eq!(border.level_seed(), &end_at(14), "{name}");
        assert_history(&border, 15, &gold);
    }

    let mut expected = primary.clone();
    let idx = 3 * 12 + 8;
    assert_eq!((expected.preset[idx], expected.outdoor[idx]), (0, 0));
    expected.preset[idx] = 52;
    expected.outdoor[idx] = 0x200;
    expected.cycles.insert(0, [52, 2, 0]);
    expected.writes.push([8, 3, 52, 0]);
    assert_eq!(border.first_corner_fill(&mut data).unwrap(), [8, 3, 52, 0]);
    let (_dir, mut empty) = archive(&[("fixture", b"no tables")], &[]);
    assert_eq!(border.first_corner_fill(&mut empty).unwrap(), [8, 3, 52, 0]);
    border.advance_border_cliffs_group().unwrap();
    assert_history(&border, 15, &gold);
    assert_eq!(
        border.level_seed(),
        &Seed::from_words(0xbe26_5655, 0x28b1_d4b8)
    );
    assert_eq!(terrain(&border), expected);
    assert_eq!(border.wilderness_flags(), 0x450);
}

#[test]
fn separate_position_and_tracker_draws_follow_the_last_shuffled_group() {
    let mut seed = end_at(14);
    let low = seed.draw();
    assert_eq!(seed, Seed::from_words(0x6191_467c, 0x15cd_58e9));
    assert_eq!(low, 0x6191_467c);
    assert_eq!(seed.draw_below(2), 1);
    assert_eq!(seed, Seed::from_words(0xbe26_5655, 0x28b1_d4b8));
}

// Only the header, row shapes, and decisive cells matter for these authored controls.
fn later_group_template(matching_wall: bool) -> Vec<u8> {
    let wall = 36;
    let group = wall + 47 * 74 * 4 * 5 + 8;
    let mut bytes = vec![0; group + 20 * 15 + 4];
    // One four-byte dependency including NUL. The wall/floor layer counts follow it.
    for (i, n) in [17, 46, 73, 0, 2, 1].into_iter().enumerate() {
        put(&mut bytes, i * 4, n);
    }
    bytes[24..27].copy_from_slice(b"src");
    put(&mut bytes, 28, 1);
    put(&mut bytes, 32, 1);
    put(&mut bytes, group - 4, 15);
    for (i, [x, y, w, h, v]) in GROUPS.into_iter().enumerate() {
        for (j, n) in [x, y, w, h, v].into_iter().enumerate() {
            put(&mut bytes, group + 20 * i + 4 * j, n as u32);
        }
        let requirement = REQUIRED[i];
        put(
            &mut bytes,
            wall + 4 * (y * 47 + x),
            1 + ((requirement - 3) << 8),
        );
    }
    if matching_wall {
        // Def 13 is present within group 6's origin range.
        put(&mut bytes, wall + 4 * 51 * 47, 0xa01);
    } else {
        // Shifting a valid DS1 box by one row changes the group without breaking the file format.
        put(&mut bytes, group + 6 * 20 + 4, 50);
    }
    bytes
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn later_group_refusal_retains_sealed_prefix_and_reuses_owned_template() {
    let mut live = installed();
    let mut rows = vec![0; 4 + 34 * 348];
    put(&mut rows, 0, 34);
    let file = b"Act1/Outdoors/BorderCliffs.ds1";
    rows[8..8 + file.len()].copy_from_slice(file);
    put(&mut rows, 4 + 0x44, 1);
    put(&mut rows, 4 + 0x4c, 1);
    for i in 1..34 {
        put(&mut rows, 4 + 348 * i, i as u32);
    }
    for matching_wall in [true, false] {
        let mut border = primary(&mut live);
        let before = terrain(&border);
        let gold = expected_histories(&before.preset);
        let template = later_group_template(matching_wall);
        let (dir, mut generated) = archive(
            &[(
                r"data\global\tiles\Act1\Outdoors\BorderCliffs.ds1",
                &template,
            )],
            &[(r"data\global\excel\lvlsub.bin", &rows)],
        );
        border.first_border_cliffs_group(&mut generated).unwrap();
        drop(generated);
        drop(dir);
        for _ in 1..6 {
            border.advance_border_cliffs_group().unwrap();
        }
        for _ in 0..2 {
            let error = border.advance_border_cliffs_group().unwrap_err();
            let reason = if matching_wall {
                "matching wall needs the free-preset test"
            } else {
                "unqualified BorderCliffs group layout"
            };
            assert!(error.to_string().contains(reason), "{error}");
            assert_history(&border, 6, &gold);
            assert_eq!(terrain(&border), before);
            assert_eq!(border.level_seed(), &end_at(5));
            assert_eq!(border.wilderness_flags(), 0x410);
        }
    }
}
