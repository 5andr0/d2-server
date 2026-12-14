//! East Blood Moor transition placement on a generated type-2 checkpoint.
use super::{CommittedTownStart, PrimaryBorder, load};
use crate::{preset_resources::fixtures::write_archive, seed::Seed};
use crate::data_source::DataSource;
use std::path::PathBuf;

const STAMPS: [[u32; 4]; 17] = [
    [5, 0, 26, 1],
    [6, 0, 27, 1],
    [5, 1, 26, 3],
    [6, 1, 27, 3],
    [5, 2, 26, 3],
    [6, 2, 27, 3],
    [5, 3, 26, 2],
    [6, 3, 27, 3],
    [5, 4, 26, 1],
    [6, 4, 27, 3],
    [5, 5, 26, 3],
    [6, 5, 27, 3],
    [5, 6, 26, 2],
    [6, 6, 27, 2],
    [5, 5, 28, 1],
    [6, 5, 28, 2],
    [0, 1, 2, 1],
];
const CHANGES: [[u32; 6]; 19] = [
    [5, 0, 6, 131585, 26, 66049],
    [6, 0, 6, 513, 27, 66049],
    [0, 1, 13, 513, 2, 66049],
    [5, 1, 0, 0, 26, 197120],
    [6, 1, 0, 0, 27, 197120],
    [0, 2, 0, 1, 0, 66049],
    [5, 2, 15, 513, 26, 197121],
    [6, 2, 12, 513, 27, 197121],
    [0, 3, 0, 1, 0, 66049],
    [5, 3, 11, 513, 26, 131585],
    [6, 3, 5, 513, 27, 197121],
    [0, 4, 0, 1, 0, 66049],
    [5, 4, 6, 513, 26, 66049],
    [6, 4, 13, 513, 27, 197121],
    [0, 5, 12, 513, 0, 66049],
    [5, 5, 0, 0, 28, 66048],
    [6, 5, 0, 0, 28, 131584],
    [5, 6, 4, 513, 26, 131585],
    [6, 6, 4, 131585, 27, 131585],
];
const PRESET: [u32; 84] = [
    9, 6, 6, 6, 6, 26, 27, 6, 6, 6, 10, 0, 2, 0, 0, 0, 0, 26, 27, 0, 0, 0, 14, 10, 0, 0, 0, 15, 12,
    26, 27, 0, 0, 0, 0, 7, 0, 0, 0, 7, 8, 26, 27, 0, 52, 0, 0, 7, 0, 0, 0, 14, 6, 26, 27, 0, 0, 0,
    0, 7, 0, 0, 0, 0, 0, 28, 28, 0, 0, 0, 0, 7, 8, 4, 4, 4, 4, 26, 27, 4, 4, 4, 4, 11,
];
const OUTDOOR: [u32; 84] = [
    513, 66049, 131585, 513, 66049, 66049, 66049, 66049, 131585, 513, 513, 256, 66049, 0, 0, 0, 0,
    197120, 197120, 0, 0, 0, 513, 513, 66049, 0, 0, 513, 513, 197121, 197121, 0, 0, 0, 0, 513,
    66049, 0, 0, 513, 513, 131585, 197121, 0, 512, 0, 0, 66049, 66049, 0, 0, 513, 513, 66049,
    197121, 0, 0, 0, 0, 198145, 66049, 0, 0, 0, 0, 66048, 131584, 0, 0, 0, 0, 513, 513, 66049, 513,
    131585, 66049, 131585, 131585, 66049, 513, 131585, 66049, 513,
];
const SLOTS: [(usize, usize, &str); 9] = [
    (2, 1, "Act1/Town/TownETrans.ds1"),
    (26, 1, "Act1/Outdoors/URiverN.ds1"),
    (26, 2, "Act1/Outdoors/URiverS.ds1"),
    (26, 3, "Act1/Outdoors/URiver.ds1"),
    (27, 1, "Act1/Outdoors/LRiverN.ds1"),
    (27, 2, "Act1/Outdoors/LRiverS.ds1"),
    (27, 3, "Act1/Outdoors/LRiver.ds1"),
    (28, 1, "Act1/Outdoors/BridgeU.ds1"),
    (28, 2, "Act1/Outdoors/BridgeL.ds1"),
];
const PREST: &str = r"data\global\excel\lvlprest.bin";

fn installed() -> DataSource {
    let path =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}

fn middle(data: &mut DataSource) -> PrimaryBorder {
    let start = CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    };
    let mut border = load(data, start, 3, 0).unwrap();
    border.first_border_cliffs_group(data).unwrap();
    for _ in 1..15 {
        border.advance_border_cliffs_group().unwrap();
    }
    border.first_corner_fill(data).unwrap();
    border.apply_border_middle(data).unwrap();
    border
}

fn diag(data: &mut DataSource) -> PrimaryBorder {
    let mut border = middle(data);
    border.apply_border_diag(data).unwrap();
    assert_eq!(border.writes().len(), 55);
    assert_eq!(border.level_seed(), &entry_seed());
    assert_eq!(border.wilderness_flags(), 0x450);
    assert_eq!(border.dimensions(), [12, 7]);
    border
}
fn entry_seed() -> Seed {
    Seed::from_words(0x1c91_4455, 0x2d21_1a08)
}
fn exit_seed() -> Seed {
    Seed::from_words(0xeb18_7f71, 0x0bea_4ecd)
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
    let r = b.town_transition_result().unwrap();
    assert!(r.column_empty);
    assert_eq!(r.crossing_offset, Some(4));
    assert_eq!(r.probes, [[5, 1]]);
    assert_eq!(r.stamps, STAMPS);
    let (past, now) = b.writes().split_at(old.writes.len());
    assert_eq!(past, old.writes.as_slice());
    assert_eq!(now, &STAMPS);
    assert_eq!(b.preset(), &PRESET);
    assert_eq!(b.outdoor(), &OUTDOOR);
    let delta: Vec<_> = (0..84)
        .filter_map(|i| {
            let (p, o, np, no) = (old.preset[i], old.outdoor[i], b.preset()[i], b.outdoor()[i]);
            ((p, o) != (np, no)).then_some([(i % 12) as u32, (i / 12) as u32, p, o, np, no])
        })
        .collect();
    assert_eq!(delta, CHANGES);
    assert_eq!(b.level_seed(), &exit_seed());
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn committed_type_two_places_the_river_crossing_and_east_town_once() {
    let mut data = installed();
    let mut b = middle(&mut data);
    let (old, saved) = (terrain(&b), controls(&b));
    let err = b.apply_town_transitions(&mut data).unwrap_err();
    assert!(err.to_string().contains("require the committed BorderDiag"));
    assert!(b.town_transition_result().is_none());
    assert_eq!(terrain(&b), old);
    assert_eq!(controls(&b), saved);
    b.apply_border_diag(&mut data).unwrap();
    let (old, saved) = (terrain(&b), controls(&b));
    assert_eq!(old.writes.len(), 55);
    assert_eq!(old.seed, entry_seed());
    assert_eq!(
        (saved.dimensions, saved.flags, saved.cursor),
        ([12, 7], 0x450, 15)
    );
    let mut seed = old.seed.clone();
    assert_eq!(seed.draw_below(5), 4);
    assert_eq!(seed, exit_seed());
    b.apply_town_transitions(&mut data).unwrap();
    check_installed(&b, &old);
    assert_eq!(controls(&b), saved);
    let (_dir, mut empty) = archives(&[("fixture", b"cache only")], &[]);
    b.first_border_cliffs_group(&mut empty).unwrap();
    b.advance_border_cliffs_group().unwrap();
    b.first_corner_fill(&mut empty).unwrap();
    b.apply_border_middle(&mut empty).unwrap();
    b.apply_border_diag(&mut empty).unwrap();
    b.apply_town_transitions(&mut empty).unwrap();
    check_installed(&b, &old);
    assert_eq!(controls(&b), saved);
}

fn put(out: &mut [u8], off: usize, n: u32) {
    out[off..off + 4].copy_from_slice(&n.to_le_bytes());
}
fn declarations() -> Vec<u8> {
    let mut out = vec![0; 4 + 29 * 432];
    put(&mut out, 0, 29);
    for (def, slot, name) in SLOTS {
        let r = 4 + 432 * def;
        put(&mut out, r, def as u32);
        put(&mut out, r + 0x28, 8);
        put(&mut out, r + 0x2c, if def == 2 { 40 } else { 8 });
        let start = r + 0x44 + slot * 60;
        out[start..start + name.len()].copy_from_slice(name.as_bytes());
    }
    out
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn late_extent_or_slot_error_retains_type_two_and_allows_clean_retry() {
    let mut b = diag(&mut installed());
    let (old, saved) = (terrain(&b), controls(&b));
    for (fault, reason) in [
        ("width", "preset or footprint"),
        ("height", "preset or footprint"),
        ("level", "preset or footprint"),
        ("def", "preset or footprint"),
        ("expansion", "preset or footprint"),
        ("east slot", "physical slot"),
        ("lower bridge", "physical slot"),
        ("table winner", "LvlPrest winner"),
    ] {
        let mut rows = declarations();
        let town = 4 + 2 * 432;
        match fault {
            "width" => put(&mut rows, town + 0x28, 16),
            "height" => put(&mut rows, town + 0x2c, 32),
            "level" => put(&mut rows, town + 4, 2),
            "def" => put(&mut rows, town, 3),
            "expansion" => put(&mut rows, town + 0x20, 1),
            "east slot" => rows[town + 0x44 + 60] = b'Z',
            "lower bridge" => rows[4 + 28 * 432 + 0x44 + 120] = b'Z',
            _ => {}
        }
        let (_dir, mut data) = if fault == "table winner" {
            archives(&[(PREST, &rows)], &[])
        } else {
            archives(&[("fixture", b"base")], &[(PREST, &rows)])
        };
        let err = b.apply_town_transitions(&mut data).unwrap_err();
        assert!(err.to_string().contains(reason), "{fault}: {err}");
        assert!(b.town_transition_result().is_none(), "{fault}");
        assert_eq!(terrain(&b), old, "{fault}");
        assert_eq!(controls(&b), saved, "{fault}");
    }
    // Only the nine selected declarations exist. Every Files count is zero.
    let rows = declarations();
    let (_dir, mut data) = archives(&[("fixture", b"no DS1 members")], &[(PREST, &rows)]);
    b.apply_town_transitions(&mut data).unwrap();
    check_installed(&b, &old);
    assert_eq!(controls(&b), saved);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn either_column_or_approach_can_refuse_a_crossing() {
    let mut data = installed();
    // Alter the identified input cells after generating a fresh installed checkpoint.
    for case in [
        "column_left",
        "column_right",
        "blocked_left",
        "blocked_right",
        "left_slot",
        "right_slot",
        "no_crossing",
        "special_seven",
    ] {
        let mut b = diag(&mut data);
        let mut stamps = STAMPS.to_vec();
        let mut probes = vec![[5, 1]];
        let mut offset = Some(4);
        match case {
            "column_left" | "column_right" => {
                let x = if case == "column_left" { 5 } else { 6 };
                b.outdoor[6 * 12 + x] |= 2;
                stamps = vec![STAMPS[16]];
                probes.clear();
                offset = None;
            }
            "no_crossing" => {
                for y in 1..=5 {
                    b.outdoor[12 * y + 4] |= 0x100;
                }
                stamps.drain(14..16);
                probes = vec![[5, 0], [1, 0], [2, 0], [3, 0], [4, 0]];
            }
            "special_seven" => {
                b.preset[5 * 12 + 6] = 7;
                b.outdoor[5 * 12 + 6] |= 0x30000;
            }
            _ => {
                match case {
                    "blocked_left" => b.outdoor[5 * 12 + 4] |= 0x100,
                    "blocked_right" => b.outdoor[5 * 12 + 7] |= 0x100,
                    "left_slot" => {
                        b.preset[5 * 12 + 5] = 6;
                        stamps[10][3] = 1;
                    }
                    "right_slot" => {
                        b.preset[5 * 12 + 6] = 6;
                        stamps[11][3] = 1;
                    }
                    _ => unreachable!(),
                }
                stamps[14][1] = 1;
                stamps[15][1] = 1;
                probes = vec![[5, 0], [1, 1]];
            }
        }
        let old = terrain(&b);
        let saved = controls(&b);
        let r = b.apply_town_transitions(&mut data).unwrap();
        assert_eq!(r.column_empty, offset.is_some(), "{case}");
        assert_eq!(r.crossing_offset, offset, "{case}");
        assert_eq!(r.probes, probes, "{case}");
        assert_eq!(r.stamps, stamps, "{case}");
        let mut wanted = old;
        for &[x, y, def, slot] in &stamps {
            let anchor = (12 * y + x) as usize;
            for dy in 0..if def == 2 { 5 } else { 1 } {
                let i = anchor + 12 * dy;
                wanted.preset[i] = if dy == 0 { def } else { 0 };
                wanted.outdoor[i] = (wanted.outdoor[i] & !0xf0000) | 0x200 | (slot << 16);
            }
        }
        wanted.writes.extend(stamps);
        if offset.is_some() {
            wanted.seed = exit_seed();
        }
        assert_eq!(terrain(&b), wanted, "{case}");
        assert_eq!(controls(&b), saved, "{case}");
    }
}
