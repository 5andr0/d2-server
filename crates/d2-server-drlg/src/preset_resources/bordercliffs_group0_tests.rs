//! Fixtures for the cold Blood Moor's first type-0 substitution group.
use crate::{
    ds1_header::{Ds1Grid, Ds1Plane},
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

const TABLE: &str = r"data\global\excel\lvlsub.bin";
const TEMPLATE: &str = r"data\global\tiles\Act1\Outdoors\BorderCliffs.ds1";
const FAILURES: [[u32; 7]; 24] = [
    [5, 2, 1, 0, 0, 17, 0],
    [1, 2, 1, 0, 0, 17, 0],
    [2, 1, 1, 0, 0, 17, 0],
    [6, 2, 1, 0, 0, 17, 0],
    [3, 2, 1, 0, 0, 17, 0],
    [1, 0, 1, 0, 0, 17, 6],
    [7, 0, 1, 0, 0, 17, 6],
    [6, 0, 1, 0, 0, 17, 6],
    [5, 1, 1, 0, 0, 17, 0],
    [7, 1, 1, 0, 0, 17, 0],
    [2, 2, 1, 0, 0, 17, 0],
    [0, 0, 1, 0, 0, 17, 9],
    [0, 1, 1, 0, 0, 17, 13],
    [4, 1, 1, 0, 0, 17, 0],
    [3, 0, 1, 0, 0, 17, 6],
    [6, 1, 1, 0, 0, 17, 0],
    [0, 2, 1, 0, 0, 17, 0],
    [4, 0, 1, 0, 0, 17, 6],
    [2, 0, 1, 0, 0, 17, 6],
    [5, 0, 1, 0, 0, 17, 6],
    [7, 2, 1, 0, 0, 17, 0],
    [1, 1, 1, 0, 0, 17, 0],
    [3, 1, 1, 0, 0, 17, 0],
    [4, 2, 1, 0, 0, 17, 0],
];

fn installed() -> DataSource {
    let path =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}

fn primary(archives: &mut DataSource) -> PrimaryBorder {
    let start = CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    };
    moor_border::load(archives, start, 3, 0).unwrap()
}

#[derive(Debug, PartialEq, Eq)]
struct PrimaryState {
    grids: [Vec<u32>; 4],
    writes: Vec<[u32; 4]>,
    cycles: Vec<[u32; 3]>,
}

fn state(border: &PrimaryBorder) -> PrimaryState {
    PrimaryState {
        grids: [
            border.preset(),
            border.link(),
            border.outdoor(),
            border.misc(),
        ]
        .map(<[u32]>::to_vec),
        writes: border.writes().to_vec(),
        cycles: border.cycles().to_vec(),
    }
}

fn incoming() -> Seed {
    Seed::from_words(0x03a5_b35f, 0x2a07_f206)
}
fn ending() -> Seed {
    Seed::from_words(0xa939_cce3, 0x3cca_b998)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn first_group_preserves_the_primary_border_and_reinspection_preserves_the_stream() {
    let mut archives = installed();
    let mut border = primary(&mut archives);
    let initial = state(&border);
    assert_eq!(initial.writes.len(), 37);
    assert_eq!(initial.cycles.len(), 10);
    assert_eq!(border.level_seed(), &incoming());
    assert!(border.border_cliffs_progress().is_none());
    for _ in 0..2 {
        let progress = border.first_border_cliffs_group(&mut archives).unwrap();
        assert_eq!(progress.next_group(), 1);
        assert_eq!(progress.rejections(), &FAILURES);
        let group = progress.group();
        assert_eq!(
            (group.origin, group.size, group.variants),
            ([0, 60], [5, 5], 5)
        );
        let grid = progress.template();
        assert_eq!(grid.bounds(), [0..47, 0..74]);
        assert_eq!(grid.source_version_and_act(), (17, 0));
        assert_eq!(grid.source_tag_and_dependency_count(), (Some(2), 1));
        assert_eq!(grid.v17_substitution_groups().unwrap().len(), 15);
        assert_eq!(grid.cell(Ds1Plane::Wall(0), 0, 60), Ok(0x0300_0e81));
        assert_eq!(grid.cell(Ds1Plane::Floor(0), 0, 60), Ok(0));
        assert_eq!(border.level_seed(), &ending());
        assert_eq!(state(&border), initial);
        assert_eq!(
            border.border_cliffs_progress().unwrap().rejections(),
            &FAILURES
        );
    }
}

#[test]
fn first_ordered_swap_and_all_48_level_draws_reconstruct_the_visit_order() {
    let mut seed = incoming();
    let mut order: Vec<_> = (0..3).flat_map(|y| (0..8).map(move |x| [x, y])).collect();
    for index in 0..24 {
        let a = seed.draw_below(24) as usize;
        if index == 0 {
            assert_eq!(seed, Seed::from_words(0x3eea_6a21, 0x0185_707e));
        }
        let b = seed.draw_below(24) as usize;
        if index == 0 {
            assert_eq!(seed, Seed::from_words(0x0721_abe3, 0x1a3d_dcd4));
            assert_eq!((a, b), (9, 3));
            assert_eq!((order[a], order[b]), ([1, 1], [3, 0]));
        }
        order.swap(a, b);
    }
    assert_eq!(seed, ending());
    assert_eq!(order, FAILURES.map(|r| [r[0], r[1]]));
}

fn put(bytes: &mut [u8], at: usize, n: u32) {
    bytes[at..at + 4].copy_from_slice(&n.to_le_bytes());
}

fn table() -> Vec<u8> {
    let mut bytes = vec![0; 4 + 34 * 348];
    put(&mut bytes, 0, 34);
    let filename = b"Act1/Outdoors/BorderCliffs.ds1";
    bytes[8..8 + filename.len()].copy_from_slice(filename);
    put(&mut bytes, 4 + 0x44, 1);
    put(&mut bytes, 4 + 0x4c, 1);
    for row in 1..34 {
        put(&mut bytes, 4 + 348 * row, row as u32);
    }
    bytes
}

// The ASCII dependency, empty planes and generated groups are authored fixture data.
const PLANE: usize = 47 * 74 * 4;
const WALL: usize = 79;
const COUNT: usize = WALL + 5 * PLANE + 4;
const GROUP: usize = COUNT + 4;

fn template(wall: u32, floor: u32) -> Vec<u8> {
    let mut bytes = vec![0; GROUP + 15 * 20 + 4];
    for (i, n) in [17, 46, 73, 0, 2, 1].into_iter().enumerate() {
        put(&mut bytes, i * 4, n);
    }
    bytes[24..70].fill(b'x');
    put(&mut bytes, WALL - 8, 1);
    put(&mut bytes, WALL - 4, 1);
    let first_cell = 60 * 47 * 4;
    put(&mut bytes, WALL + first_cell, wall);
    put(&mut bytes, WALL + 2 * PLANE + first_cell, floor);
    // A group-width pitch would read a sentinel instead of this group's wall.
    put(&mut bytes, WALL + 60 * 5 * 4, 0x3f01);
    put(&mut bytes, COUNT, 15);
    for index in 0..15 {
        let group = if index == 0 {
            [0, 60, 5, 5, 5]
        } else {
            [44, 73, 1, 1, 1]
        };
        for (i, n) in group.into_iter().enumerate() {
            put(&mut bytes, GROUP + index * 20 + i * 4, n);
        }
    }
    bytes
}

#[test]
fn v17_reads_five_words_without_padding_and_checks_last_variant_and_path_tail() {
    let source = template(0xe01, 0);
    let grid = Ds1Grid::parse(&source).unwrap();
    let groups = grid.v17_substitution_groups().unwrap();
    assert_eq!(groups.len(), 15);
    assert_eq!(
        (groups[0].origin, groups[0].size, groups[0].variants),
        ([0, 60], [5, 5], 5)
    );
    assert_eq!(
        (groups[14].origin, groups[14].size, groups[14].variants),
        ([44, 73], [1, 1], 1)
    );
    let last = GROUP + 14 * 20;
    for (label, offset, value) in [
        ("last variant beyond plane", last, 45),
        ("last rectangle below plane", last + 4, 74),
        ("missing variants", last + 16, 0),
        ("zero rectangle width", last + 8, 0),
        ("negative group count", COUNT, u32::MAX),
        ("unsupported paths", source.len() - 4, 1),
    ] {
        let mut bytes = source.clone();
        put(&mut bytes, offset, value);
        assert!(
            Ds1Grid::parse(&bytes)
                .unwrap()
                .v17_substitution_groups()
                .is_err(),
            "{label}"
        );
    }
    for end in [last + 19, source.len() - 1] {
        assert!(
            Ds1Grid::parse(&source[..end])
                .unwrap()
                .v17_substitution_groups()
                .is_err()
        );
    }
    let mut padded = source.clone();
    padded.splice(COUNT..COUNT, [0; 4]);
    assert!(
        Ds1Grid::parse(&padded)
            .unwrap()
            .v17_substitution_groups()
            .is_err()
    );
}

fn generated_archives(
    table: &[u8],
    ds1: &[u8],
    move_table_to_base: bool,
    shadow_ds1: bool,
) -> (tempfile::TempDir, DataSource) {
    let dir = tempfile::tempdir().unwrap();
    let mut base = vec![(TEMPLATE, ds1)];
    let mut patch = Vec::new();
    if move_table_to_base {
        base.push((TABLE, table));
    } else {
        patch.push((TABLE, table));
    }
    if shadow_ds1 {
        patch.push((TEMPLATE, ds1));
    }
    write_archive(dir.path().join("d2data.mpq"), &base);
    if !patch.is_empty() {
        write_archive(dir.path().join("Patch_D2.mpq"), &patch);
    }
    let archives = DataSource::open_legacy(dir.path(), false).unwrap();
    (dir, archives)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn refusals_leave_the_same_owner_retryable_and_wall_precedes_floor() {
    let mut data = installed();
    let mut border = primary(&mut data);
    let initial = state(&border);
    let rows = table();
    let ds1 = template(0xe01, 0);
    let mut variants = ds1.clone();
    put(&mut variants, GROUP + 16, 4);
    let mut bad_later = ds1.clone();
    put(&mut bad_later, GROUP + 14 * 20, 45);
    let mut setting = rows.clone();
    put(&mut setting, 4 + 0x44, 0);
    for (label, table, ds, table_base, shadow) in [
        (
            "matching wall needs the free-preset test",
            &rows,
            template(0xa01, 0),
            false,
            false,
        ),
        (
            "sentinel needs the free-preset test",
            &rows,
            template(0x3f01, 0),
            false,
            false,
        ),
        (
            "needs the floor preset test",
            &rows,
            template(0, 2),
            false,
            false,
        ),
        (
            "needs another template cell",
            &rows,
            template(0, 0),
            false,
            false,
        ),
        (
            "unqualified BorderCliffs first group",
            &rows,
            variants,
            false,
            false,
        ),
        (
            "group or variant extends beyond its plane",
            &rows,
            bad_later,
            false,
            false,
        ),
        (
            "complete zero path count",
            &rows,
            ds1[..ds1.len() - 1].to_vec(),
            false,
            false,
        ),
        (
            "unqualified LvlSub type-zero border settings",
            &setting,
            ds1.clone(),
            false,
            false,
        ),
        (
            "unqualified installed LvlSub type-zero dispatch",
            &rows,
            ds1.clone(),
            true,
            false,
        ),
        (
            "unqualified installed BorderCliffs DS1 layout",
            &rows,
            ds1,
            false,
            true,
        ),
    ] {
        let (_dir, mut archives) = generated_archives(table, &ds, table_base, shadow);
        let error = border.first_border_cliffs_group(&mut archives).unwrap_err();
        assert!(error.to_string().contains(label), "{label}: {error}");
        assert!(border.border_cliffs_progress().is_none(), "{label}");
        assert_eq!(border.level_seed(), &incoming(), "{label}");
        assert_eq!(state(&border), initial, "{label}");
    }

    // A different decisive wall requires Def 18. Its mismatch takes priority over an active floor.
    let (_dir, mut generated) = generated_archives(&rows, &template(0xf01, 2), false, false);
    let progress = border.first_border_cliffs_group(&mut generated).unwrap();
    assert_eq!(
        progress.rejections(),
        &FAILURES.map(|mut r| {
            r[5] = 18;
            r
        })
    );
    assert_eq!(border.level_seed(), &ending());
    assert_eq!(state(&border), initial);
    let mut installed_retry = primary(&mut data);
    let (_dir2, mut malformed) = generated_archives(&rows, &template(0xa01, 0), false, false);
    assert!(
        installed_retry
            .first_border_cliffs_group(&mut malformed)
            .is_err()
    );
    assert_eq!(
        installed_retry
            .first_border_cliffs_group(&mut data)
            .unwrap()
            .rejections(),
        &FAILURES
    );
    assert_eq!(installed_retry.level_seed(), &ending());
    let cached = installed_retry
        .first_border_cliffs_group(&mut malformed)
        .unwrap();
    assert_eq!(cached.rejections(), &FAILURES);
    assert_eq!(installed_retry.level_seed(), &ending());
    assert_eq!(state(&installed_retry), initial);
}
