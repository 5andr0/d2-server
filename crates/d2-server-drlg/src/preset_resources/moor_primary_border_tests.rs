//! Check the cold Blood Moor's primary border against the installed tables.
use std::path::PathBuf;

use crate::preset_resources::{
    act1_town::{
        cold_room::{self, CommittedTownStart},
        moor_border::{self, PrimaryBorder},
    },
    fixtures::write_archive,
};
use crate::seed::Seed;
use crate::data_source::DataSource;

const WRITES: [[u32; 4]; 37] = [
    [0, 5, 5, 1],
    [0, 5, 12, 0],
    [0, 1, 13, 0],
    [0, 0, 5, 2],
    [0, 0, 9, 0],
    [1, 0, 6, 1],
    [2, 0, 6, 2],
    [3, 0, 6, 0],
    [4, 0, 6, 1],
    [5, 0, 6, 2],
    [6, 0, 6, 0],
    [7, 0, 6, 1],
    [8, 0, 6, 2],
    [9, 0, 6, 0],
    [10, 0, 6, 1],
    [11, 0, 6, 2],
    [11, 0, 10, 0],
    [11, 1, 7, 1],
    [11, 2, 7, 2],
    [11, 2, 7, 0],
    [11, 3, 7, 1],
    [11, 4, 7, 2],
    [11, 5, 7, 0],
    [11, 6, 7, 1],
    [11, 6, 11, 0],
    [10, 6, 4, 1],
    [9, 6, 4, 2],
    [8, 6, 4, 0],
    [7, 6, 4, 1],
    [6, 6, 4, 2],
    [5, 6, 4, 0],
    [4, 6, 4, 1],
    [3, 6, 4, 2],
    [2, 6, 4, 0],
    [1, 6, 4, 1],
    [0, 6, 4, 2],
    [0, 6, 8, 0],
];
const CYCLES: [[u32; 3]; 10] = [
    [8, 1, 0],
    [4, 3, 2],
    [11, 1, 0],
    [7, 3, 1],
    [10, 1, 0],
    [6, 3, 2],
    [9, 1, 0],
    [13, 1, 0],
    [12, 1, 0],
    [5, 3, 2],
];
// The zero-anchor cells include three linked positions on the town-facing side.
const ANCHORS: [[u32; 5]; 31] = [
    [0, 0, 9, 513, 0],
    [1, 0, 6, 0x10201, 0],
    [2, 0, 6, 0x20201, 0],
    [3, 0, 6, 513, 0],
    [4, 0, 6, 0x10201, 0],
    [5, 0, 6, 0x20201, 0],
    [6, 0, 6, 513, 0],
    [7, 0, 6, 0x10201, 0],
    [8, 0, 6, 0x20201, 0],
    [9, 0, 6, 513, 0],
    [10, 0, 6, 0x10201, 0],
    [11, 0, 10, 513, 0],
    [0, 1, 13, 513, 32],
    [11, 1, 7, 0x10201, 0],
    [11, 2, 7, 513, 16],
    [11, 3, 7, 0x10201, 16],
    [11, 4, 7, 0x30601, 16],
    [0, 5, 12, 513, 32],
    [11, 5, 7, 513, 16],
    [0, 6, 8, 513, 0],
    [1, 6, 4, 0x10201, 0],
    [2, 6, 4, 513, 0],
    [3, 6, 4, 0x20201, 0],
    [4, 6, 4, 0x10201, 0],
    [5, 6, 4, 513, 0],
    [6, 6, 4, 0x20201, 0],
    [7, 6, 4, 0x10201, 0],
    [8, 6, 4, 513, 0],
    [9, 6, 4, 0x20201, 0],
    [10, 6, 4, 0x10201, 0],
    [11, 6, 11, 513, 16],
];
const VERTICES: [[u32; 3]; 7] = [
    [0, 6, 0],
    [0, 5, 3],
    [0, 1, 0],
    [0, 0, 0],
    [11, 0, 0],
    [11, 2, 1],
    [11, 6, 0],
];
// Def, low, high on its first appearance. The level-local starting slot is zero for all ten.
const DRAWS: [[u32; 3]; 10] = [
    [5, 0xd1f06b71, 0x1ad48e07],
    [12, 0xc8accbfc, 0x57906328],
    [13, 0x142f1c14, 0x53b33398],
    [9, 0x5b370efc, 0x86b297a],
    [6, 0x211f7166, 0x260b8c5f],
    [10, 0x43eb2fdd, 0xdd0b601],
    [7, 0x23a6db12, 0x1c541021],
    [11, 0x4ae0c4fb, 0xedebdec],
    [4, 0x64c58313, 0x1f3b25c0],
    [8, 0x3a5b35f, 0x2a07f206],
];
const VIS: [i32; 8] = [3, 1, 0, 8, 8, 8, 8, 0];
const WARP: [i32; 8] = [-1, -1, -1, 0, 1, 2, 3, -1];

fn installed() -> DataSource {
    let path =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}

fn east() -> CommittedTownStart {
    CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    }
}

/// The map-seed-3 Blood Moor extent (12 x 7 outdoor cells).
const EAST_MOOR_SIZE: [i32; 2] = [96, 56];

fn assert_primary(border: &PrimaryBorder) {
    assert_eq!(border.dimensions(), [12, 7]);
    assert_eq!(border.vis(), &VIS);
    assert_eq!(border.warp(), &WARP);
    assert_eq!(border.orth_levels(), [1, 3]);
    assert_eq!(border.vertices(), &VERTICES);
    assert_eq!(border.writes(), &WRITES);
    assert_eq!(border.cycles(), &CYCLES);
    assert_eq!(
        border.level_seed(),
        &Seed::from_words(0x03a5_b35f, 0x2a07_f206)
    );

    let mut preset = [0; 84];
    let mut outdoor = [0; 84];
    let mut link = [0; 84];
    for y in 1..=5 {
        link[y * 12] = 0x20;
        outdoor[y * 12] = 1;
    }
    for y in 2..=6 {
        link[y * 12 + 11] = 0x10;
        outdoor[y * 12 + 11] = 1;
    }
    for &[x, y, def, flags, expected_link] in &ANCHORS {
        let i = (y * 12 + x) as usize;
        assert_eq!(link[i], expected_link);
        preset[i] = def;
        outdoor[i] = flags;
    }
    assert_eq!(border.preset(), &preset);
    assert_eq!(border.outdoor(), &outdoor);
    assert_eq!(border.link(), &link);
    assert_eq!(border.misc(), &[0u32; 84]);
    assert_eq!(border.preset().iter().filter(|&&v| v != 0).count(), 31);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn cold_moor_preserves_ordered_overwrites_and_stops_before_room_emission() {
    let mut archives = installed();
    let border = moor_border::load(&mut archives, east(), 3, 0).unwrap();
    assert_primary(&border);
    // Replay each tracker against the observed writes. An overwritten cell still
    // participated in the cycle. Bound one advances the level stream once.
    let mut state = (0x4053_b4eb_u32, 666_u32);
    let mut slots = [None; 14];
    let mut draws = 0;
    for &[_, _, def, slot] in border.writes() {
        let files = if (4..=7).contains(&def) { 3 } else { 1 };
        let prev = slots[def as usize].get_or_insert_with(|| {
            let val = u64::from(state.0) * 0x6ac6_90c5 + u64::from(state.1);
            state = (val as u32, (val >> 32) as u32);
            assert_eq!(DRAWS[draws], [def, state.0, state.1]);
            assert_eq!(state.0 % files, 0);
            draws += 1;
            state.0 % files
        });
        *prev = (*prev + 1) % files;
        assert_eq!(slot, *prev);
    }
    assert_eq!(draws, 10);
    assert_eq!(border.level_seed(), &Seed::from_words(state.0, state.1));
    assert_primary(&border);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn rejected_generation_inputs_leave_owned_border_and_town_streams_intact() {
    let mut archives = installed();
    let retained = moor_border::load(&mut archives, east(), 3, 0).unwrap();
    let town = cold_room::load(&mut archives, east(), EAST_MOOR_SIZE).unwrap();
    let cells = town.collision.cells.clone();
    for (name, start, act, difficulty) in [
        ("other act stream", east(), 4, 0),
        (
            "town phase substituted for saved act checkpoint",
            CommittedTownStart {
                drlg_start_seed: 0x4053_b4ea,
                ..east()
            },
            3,
            0,
        ),
        (
            "missing Moor",
            CommittedTownStart {
                moor_origin: None,
                ..east()
            },
            3,
            0,
        ),
        (
            "detached Moor",
            CommittedTownStart {
                moor_origin: Some([928, 904]),
                ..east()
            },
            3,
            0,
        ),
        (
            "wrong town",
            CommittedTownStart {
                town_origin: [872, 912],
                ..east()
            },
            3,
            0,
        ),
        (
            "wrong direction",
            CommittedTownStart {
                direction: 0,
                ..east()
            },
            3,
            0,
        ),
        (
            "real north-facing layout",
            CommittedTownStart {
                direction: 0,
                town_origin: [1104, 1176],
                moor_origin: Some([1064, 1120]),
                drlg_start_seed: 0xac69_0eea,
            },
            16,
            0,
        ),
        ("other difficulty", east(), 3, 1),
    ] {
        assert!(
            moor_border::load(&mut archives, start, act, difficulty).is_err(),
            "{name}"
        );
    }
    assert_primary(&retained);
    assert_eq!(town.collision.cells, cells);
    assert_eq!(town.marker.room_index, 24);
    assert_eq!(town.active_near, [24]);
    assert_eq!(town.logical_near, [32, 25, 31, 30, 18, 24, 23, 17, 16]);
    assert_eq!(town.level_seed, Seed::from_words(0x07a8_dbd4, 0x2bdf_c3cf));
    assert_eq!(
        town.tiles.post_tile_seed,
        Seed::from_words(0x20aa_5af5, 0x49f1_ff53)
    );
    assert_eq!(town.room_seed, Seed::from_words(0x0bb1_cddc, 0x0d9f_dfe5));
    assert_eq!(town.active_seed, Seed::from_words(0x0bb1_cddc, 666));
    assert_eq!(
        town.plan
            .same_level_near_rooms(24)
            .unwrap()
            .cross_level_vis_mask,
        1
    );
}

fn put(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

// Generate only the consulted columns. These are authored rows with no DS1,
// DT1, LvlSub or rooms. The successful baseline qualifies each single-column
// refusal independently of an absent member or unrelated parse failure.
fn generated_rows() -> (Vec<u8>, Vec<u8>) {
    let mut defs = vec![0; 4 + 18 * 0x9c];
    put(&mut defs, 0, 18);
    let mut presets = vec![0; 4 + 14 * 0x1b0];
    put(&mut presets, 0, 14);
    for (id, w, h, x, y, drlg, typ) in [
        (1, 56, 40, -1, -1, 2, 1),
        (2, 80, 80, -1, -1, 3, 2),
        (3, 80, 80, 1000, 1000, 3, 2),
        (4, 80, 80, 1000, 1000, 3, 2),
        (17, 40, 48, -1, -1, 3, 2),
    ] {
        let base = 4 + id * 0x9c;
        for i in 0..3 {
            put(&mut defs, base + 0xc + 4 * i, w);
            put(&mut defs, base + 0x18 + 4 * i, h);
        }
        for (off, value) in [
            (0x24, x),
            (0x28, y),
            (0x30, drlg),
            (0x34, typ),
            (0x90, i32::from(id == 1)),
        ] {
            put(&mut defs, base + off, value);
        }
        for slot in 0..8 {
            let (vis, warp) = match (id, slot) {
                (2..=4, 3..=6) => (id as i32 + 6, slot as i32 - 3),
                (17, 0..=1) => (18 + slot as i32, 6 + slot as i32),
                _ => (0, -1),
            };
            put(&mut defs, base + 0x48 + 4 * slot, vis);
            put(&mut defs, base + 0x68 + 4 * slot, warp);
        }
    }
    for def in 4..=13 {
        let base = 4 + def * 0x1b0;
        for (off, value) in [
            (0, def as i32),
            (0x28, 8),
            (0x2c, 8),
            (0x40, if def <= 7 { 3 } else { 1 }),
        ] {
            put(&mut presets, base + off, value);
        }
    }
    (defs, presets)
}

fn with_rows(defs: &[u8], presets: &[u8]) -> std::io::Result<PrimaryBorder> {
    let dir = tempfile::tempdir()?;
    write_archive(
        dir.path().join("d2data.mpq"),
        &[(r"data\global\excel\unused.bin", b"fixture base")],
    );
    write_archive(
        dir.path().join("Patch_D2.mpq"),
        &[
            (r"data\global\excel\leveldefs.bin", defs),
            (r"data\global\excel\lvlprest.bin", presets),
        ],
    );
    let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
    moor_border::load(&mut archives, east(), 3, 0)
}

#[test]
fn qualifying_table_rows_and_distinct_source_shape_refusals() {
    let (defs, presets) = generated_rows();
    let retained = with_rows(&defs, &presets).unwrap();
    assert_primary(&retained);
    for (label, id, off, value) in [
        ("Cold Plains has no width", 3, 0x0c, 0),
        ("shifted Stony Field anchor", 4, 0x24, 1008),
        ("town no longer preset", 1, 0x30, 3),
        ("Moor no longer outdoor", 2, 0x30, 2),
        ("Cold Plains no longer outdoor", 3, 0x30, 2),
        ("declared width confused with committed width", 2, 0x0c, 96),
        ("town reciprocal Vis changed", 1, 0x48, 3),
        ("town reciprocal warp changed", 1, 0x68, 0),
        ("extra open Vis", 2, 0x48 + 7 * 4, 4),
        ("changed warp", 2, 0x68 + 3 * 4, -1),
    ] {
        let mut changed = defs.clone();
        put(&mut changed, 4 + id * 0x9c + off, value);
        assert!(with_rows(&changed, &presets).is_err(), "{label}");
    }
    let mut missing = defs[..4 + 3 * 0x9c].to_vec();
    put(&mut missing, 0, 3);
    assert!(with_rows(&missing, &presets).is_err(), "no Cold Plains row");
    for (label, def, off, value) in [
        ("wrong Def identity", 5, 0, 12),
        ("zero Files", 4, 0x40, 0),
        ("straight cycle has wrong length", 7, 0x40, 2),
        ("joint cycle has wrong length", 12, 0x40, 3),
        ("wide footprint", 10, 0x28, 16),
        ("short footprint", 9, 0x2c, 4),
    ] {
        let mut changed = presets.clone();
        put(&mut changed, 4 + def * 0x1b0 + off, value);
        assert!(with_rows(&defs, &changed).is_err(), "{label}");
    }
    assert_primary(&retained);
}

#[test]
fn each_compiled_member_requires_its_winning_overlay() {
    let (defs, presets) = generated_rows();
    let members = [
        (r"data\global\excel\leveldefs.bin", defs.as_slice()),
        (r"data\global\excel\lvlprest.bin", presets.as_slice()),
    ];
    for (index, member) in members.iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        write_archive(dir.path().join("d2data.mpq"), &members);
        write_archive(dir.path().join("Patch_D2.mpq"), &members[index..=index]);
        let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
        let err = moor_border::load(&mut archives, east(), 3, 0).unwrap_err();
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::Unsupported,
            "patch winner {}",
            member.0
        );
        assert_eq!(
            err.to_string(),
            "unqualified installed Blood Moor table winners"
        );
    }
}
