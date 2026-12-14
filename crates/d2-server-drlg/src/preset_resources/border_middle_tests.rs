//! First successful secondary substitution on the generation-owned east Blood Moor.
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

const ORDER: [[u32; 2]; 21] = [
    [4, 0],
    [5, 0],
    [1, 0],
    [2, 1],
    [0, 0],
    [6, 0],
    [3, 2],
    [1, 2],
    [1, 1],
    [4, 1],
    [4, 2],
    [0, 1],
    [6, 1],
    [3, 1],
    [0, 2],
    [2, 0],
    [5, 2],
    [6, 2],
    [5, 1],
    [2, 2],
    [3, 0],
];
const REJECTIONS: [[u32; 7]; 3] = [
    [4, 0, 3, 0, 0, 0, 66049],
    [5, 0, 3, 0, 0, 0, 131585],
    [1, 0, 3, 0, 0, 0, 66049],
];
const CALLBACKS: [[u32; 6]; 30] = [
    [2, 1, 0, 0, 0, 0],
    [3, 1, 0, 0, 0, 0],
    [4, 1, 0, 0, 0, 0],
    [5, 1, 0, 0, 0, 0],
    [6, 1, 0, 0, 0, 0],
    [7, 1, 0, 0, 0, 0],
    [2, 2, 0, 0, 0, 0],
    [3, 2, 0, 0, 15, 513],
    [4, 2, 0, 0, 12, 513],
    [5, 2, 0, 0, 15, 513],
    [6, 2, 0, 0, 12, 513],
    [7, 2, 0, 0, 0, 0],
    [2, 3, 0, 0, 0, 0],
    [3, 3, 0, 0, 7, 513],
    [4, 3, 0, 0, 8, 513],
    [5, 3, 0, 0, 11, 513],
    [6, 3, 0, 0, 5, 513],
    [7, 3, 0, 0, 0, 0],
    [2, 4, 0, 0, 0, 0],
    [3, 4, 0, 0, 14, 513],
    [4, 4, 0, 0, 6, 513],
    [5, 4, 0, 0, 6, 513],
    [6, 4, 0, 0, 13, 513],
    [7, 4, 0, 0, 0, 0],
    [2, 5, 0, 0, 0, 0],
    [3, 5, 0, 0, 0, 0],
    [4, 5, 0, 0, 0, 0],
    [5, 5, 0, 0, 0, 0],
    [6, 5, 0, 0, 0, 0],
    [7, 5, 0, 0, 0, 0],
];
const PRESET: [u32; 84] = [
    9, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 10, 13, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 15, 12, 15,
    12, 0, 0, 0, 0, 7, 0, 0, 0, 7, 8, 11, 5, 0, 52, 0, 0, 7, 0, 0, 0, 14, 6, 6, 13, 0, 0, 0, 0, 7,
    12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 8, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 11,
];
const OUTDOOR: [u32; 84] = [
    513, 66049, 131585, 513, 66049, 131585, 513, 66049, 131585, 513, 66049, 513, 513, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 66049, 1, 0, 0, 513, 513, 513, 513, 0, 0, 0, 0, 513, 1, 0, 0, 513, 513, 513,
    513, 0, 512, 0, 0, 66049, 1, 0, 0, 513, 513, 513, 513, 0, 0, 0, 0, 198145, 513, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 513, 513, 66049, 513, 131585, 66049, 513, 131585, 66049, 513, 131585, 66049,
    513,
];
const GROUPS: [[u32; 5]; 9] = [
    [0, 7, 6, 6, 10],
    [0, 0, 6, 6, 12],
    [0, 33, 5, 6, 5],
    [0, 26, 5, 6, 6],
    [0, 20, 6, 5, 5],
    [0, 14, 6, 5, 6],
    [0, 45, 4, 5, 1],
    [0, 40, 5, 4, 1],
    [0, 51, 4, 4, 1],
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

fn cliffs(border: &mut PrimaryBorder, data: &mut DataSource) {
    border.first_border_cliffs_group(data).unwrap();
    for _ in 1..15 {
        border.advance_border_cliffs_group().unwrap();
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Controls {
    histories: Vec<Vec<[u32; 7]>>,
    vertices: Vec<[u32; 3]>,
    cycles: Vec<[u32; 3]>,
    dimensions: [usize; 2],
    link: Vec<u32>,
    misc: Vec<u32>,
    vis: [i32; 8],
    warp: [i32; 8],
    orth: [i32; 2],
    flags: u32,
}

fn controls(border: &PrimaryBorder) -> Controls {
    let progress = border.border_cliffs_progress().unwrap();
    assert_eq!(progress.next_group(), 15);
    let histories = (0..15)
        .map(|i| progress.rejections_for(i).unwrap().to_vec())
        .collect();
    Controls {
        histories,
        vertices: border.vertices().to_vec(),
        cycles: border.cycles().to_vec(),
        dimensions: border.dimensions(),
        link: border.link().to_vec(),
        misc: border.misc().to_vec(),
        vis: *border.vis(),
        warp: *border.warp(),
        orth: border.orth_levels(),
        flags: border.wilderness_flags(),
    }
}

fn assert_result(border: &PrimaryBorder, old_writes: &[[u32; 4]], saved: &Controls) {
    let result = border.border_middle_result().unwrap();
    assert_eq!(result.group_index, 5);
    assert_eq!(
        (
            result.group.origin,
            result.group.size,
            result.group.variants
        ),
        ([0, 14], [6, 5], 6)
    );
    assert_eq!(result.order.as_slice(), &ORDER);
    assert_eq!(result.rejections.as_slice(), &REJECTIONS);
    assert_eq!((result.origin, result.variant), ([2, 1], 2));
    assert_eq!(result.callbacks.as_slice(), &CALLBACKS);
    assert_eq!(border.preset(), &PRESET);
    assert_eq!(border.outdoor(), &OUTDOOR);
    let stamps: Vec<_> = CALLBACKS
        .iter()
        .filter(|r| r[4] != 0)
        .map(|r| [r[0], r[1], r[4], 0])
        .collect();
    let (unchanged, added) = border.writes().split_at(old_writes.len());
    assert_eq!(unchanged, old_writes);
    assert_eq!(added, stamps.as_slice());
    assert_eq!(stamps.len(), 12);
    assert_eq!(CALLBACKS.iter().filter(|r| r[2..4] != r[4..6]).count(), 12);
    assert_eq!(
        border.level_seed(),
        &Seed::from_words(0x8194_4ce4, 0x3d1e_756c)
    );
    assert_eq!(controls(border), *saved);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn committed_corner_selects_one_group_and_caches_all_thirty_callbacks() {
    let mut data = installed();
    let mut border = primary(&mut data);
    cliffs(&mut border, &mut data);
    let before = controls(&border);
    let seed = border.level_seed().clone();
    assert!(border.apply_border_middle(&mut data).is_err());
    assert!(border.border_middle_result().is_none());
    assert_eq!(controls(&border), before);
    assert_eq!(border.level_seed(), &seed);
    assert_eq!(border.first_corner_fill(&mut data).unwrap(), [8, 3, 52, 0]);
    assert_eq!(
        border.level_seed(),
        &Seed::from_words(0xbe26_5655, 0x28b1_d4b8)
    );
    let saved = controls(&border);
    assert_eq!(saved.histories.iter().map(Vec::len).sum::<usize>(), 550);
    assert_eq!(saved.cycles.len(), 11);
    assert_eq!(saved.flags, 0x450);
    let old_writes = border.writes().to_vec();
    assert_eq!(old_writes.len(), 38);
    let (old_preset, old_outdoor) = (border.preset().to_vec(), border.outdoor().to_vec());
    border.apply_border_middle(&mut data).unwrap();
    assert_result(&border, &old_writes, &saved);
    // Inspect all 84 before/after pairs, including the inherited Def 52 corner stamp.
    for i in 0..84 {
        let changed = CALLBACKS
            .iter()
            .any(|r| r[2..4] != r[4..6] && (r[1] * 12 + r[0]) as usize == i);
        assert_eq!(
            (old_preset[i], old_outdoor[i]) != (border.preset()[i], border.outdoor()[i]),
            changed
        );
    }
    let (_dir, mut empty) = archives(&[("fixture", b"empty")], &[]);
    assert_eq!(border.first_corner_fill(&mut empty).unwrap(), [8, 3, 52, 0]);
    border.advance_border_cliffs_group().unwrap();
    border.apply_border_middle(&mut empty).unwrap();
    assert_result(&border, &old_writes, &saved);
}

#[test]
fn positive_bounds_account_for_the_entire_pass() {
    let mut seed = Seed::from_words(0xbe26_5655, 0x28b1_d4b8);
    assert_eq!(seed.draw_below(9), 5);
    assert_eq!(seed, Seed::from_words(0x0480_1421, 0x4f4f_5cee));
    let mut order: Vec<[u32; 2]> = (0..3).flat_map(|y| (0..7).map(move |x| [x, y])).collect();
    for _ in 0..21 {
        let a = seed.draw_below(21) as usize;
        let b = seed.draw_below(21) as usize;
        order.swap(a, b);
    }
    assert_eq!(order.as_slice(), &ORDER);
    assert_eq!(seed, Seed::from_words(0x9289_2c95, 0x67b3_2e3b));
    assert_eq!(seed.draw_below(6), 2);
    assert_eq!(seed, Seed::from_words(0x8194_4ce4, 0x3d1e_756c));
}

const SUB: &str = r"data\global\excel\lvlsub.bin";
const PREST: &str = r"data\global\excel\lvlprest.bin";
const MIDDLE: &str = r"data\global\tiles\Act1\Outdoors\BorderMiddle.ds1";
fn put(b: &mut [u8], at: usize, n: u32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes());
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
    let mut rows = vec![0; 4 + 348 * 34];
    put(&mut rows, 0, 34);
    for i in 0..34 {
        put(&mut rows, 4 + 348 * i, i as u32);
    }
    let r = 4 + 348;
    let name = b"Act1/Outdoors/BorderMiddle.ds1";
    rows[r + 4..r + 4 + name.len()].copy_from_slice(name);
    put(&mut rows, r + 0x4c, 1);
    rows
}

fn declarations() -> Vec<u8> {
    let mut b = vec![0; 4 + 16 * 432];
    put(&mut b, 0, 16);
    for def in 4..=15 {
        let r = 4 + 432 * def;
        for (off, n) in [(0, def as u32), (0x28, 8), (0x2c, 8)] {
            put(&mut b, r + off, n);
        }
        // An explicit physical slot is available even when Files is zero.
        let name = format!("Act1/Outdoors/Bord{}.ds1", def - 3);
        b[r + 0x44..r + 0x44 + name.len()].copy_from_slice(name.as_bytes());
    }
    b
}

const WALL: usize = 79;
const FLOOR: usize = WALL + 2 * 90 * 55 * 4;
fn at(start: usize, x: usize, y: usize) -> usize {
    start + 4 * (90 * y + x)
}
fn template() -> Vec<u8> {
    let tail = WALL + 5 * 90 * 55 * 4 + 8;
    let mut b = vec![0; tail + 20 * 9 + 4];
    for (i, n) in [17, 89, 54, 0, 2, 1].into_iter().enumerate() {
        put(&mut b, 4 * i, n);
    }
    b[24..70].fill(b'x');
    put(&mut b, 71, 1);
    put(&mut b, 75, 1);
    put(&mut b, tail - 4, 9);
    for (i, group) in GROUPS.into_iter().enumerate() {
        for (j, n) in group.into_iter().enumerate() {
            put(&mut b, tail + 20 * i + 4 * j, n);
        }
    }
    for [dx, dy, _, _, def, _] in CALLBACKS {
        let (x, y) = ((dx - 2) as usize, (dy - 1) as usize);
        put(&mut b, at(FLOOR, x, 14 + y), 2);
        if def == 0 {
            put(&mut b, at(FLOOR, 21 + x, 14 + y), 2);
        } else {
            put(&mut b, at(WALL, 21 + x, 14 + y), 1 + ((def - 3) << 8));
        }
    }
    b
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn late_member_and_callback_failures_leave_the_corner_retryable() {
    let mut installed = installed();
    let mut border = primary(&mut installed);
    cliffs(&mut border, &mut installed);
    border.first_corner_fill(&mut installed).unwrap();
    let saved = controls(&border);
    let before_p = border.preset().to_vec();
    let before_o = border.outdoor().to_vec();
    let writes = border.writes().to_vec();
    for (fault, reason) in [
        ("table winner", "LvlSub type-one dispatch"),
        ("template winner", "installed BorderMiddle DS1 layout"),
        ("preset table winner", "BorderMiddle LvlPrest winner"),
        ("dispatch", "LvlSub type-one border settings"),
        ("duplicate type", "LvlSub type-one dispatch"),
        ("v17 tail", "zero path count"),
        ("selected group", "selected BorderMiddle group"),
        ("validation wall", "BorderMiddle validation predicate"),
        ("late blank", "BorderMiddle blank-cell callback"),
        (
            "late footprint",
            "BorderMiddle replacement footprint or row",
        ),
        ("late slot", "BorderMiddle physical slot zero"),
    ] {
        let (mut sub, mut ds, mut prest) = (sub_table(), template(), declarations());
        let row13 = 4 + 13 * 432;
        match fault {
            "dispatch" => put(&mut sub, 4 + 348 + 0x44, 1),
            "duplicate type" => put(&mut sub, 4 + 348 * 33, 1),
            "selected group" => put(&mut ds, 99087 + 5 * 20 + 16, 5),
            "v17 tail" => {
                ds.pop();
            }
            "validation wall" => put(&mut ds, at(WALL, 5, 18), 0x0c01),
            "late blank" => put(&mut ds, at(FLOOR, 26, 18), 0),
            "late footprint" => put(&mut prest, row13 + 0x28, 16),
            "late slot" => prest[row13 + 0x44] = b'Z',
            _ => {}
        }
        let mut base = vec![(MIDDLE, ds.as_slice())];
        let mut patch = Vec::new();
        if fault == "template winner" {
            patch.push((MIDDLE, ds.as_slice()));
        }
        for (key, bytes, to_base) in [
            (SUB, sub.as_slice(), fault == "table winner"),
            (PREST, prest.as_slice(), fault == "preset table winner"),
        ] {
            if to_base {
                base.push((key, bytes));
            } else {
                patch.push((key, bytes));
            }
        }
        let (_dir, mut bad) = archives(&base, &patch);
        let err = border.apply_border_middle(&mut bad).unwrap_err();
        assert!(err.to_string().contains(reason), "{fault}: {err}");
        assert!(border.border_middle_result().is_none(), "{fault}");
        assert_eq!(
            border.level_seed(),
            &Seed::from_words(0xbe26_5655, 0x28b1_d4b8),
            "{fault}"
        );
        assert_eq!(border.preset(), before_p.as_slice(), "{fault}");
        assert_eq!(border.outdoor(), before_o.as_slice(), "{fault}");
        assert_eq!(border.writes(), writes.as_slice(), "{fault}");
        assert_eq!(controls(&border), saved, "{fault}");
    }
    // Alter one cell in the chosen physical variant. The retry must read the new
    // declaration and use it even with zero Files and no downstream DS1 in either archive.
    let (sub, mut ds, prest) = (sub_table(), template(), declarations());
    put(&mut ds, at(WALL, 22, 15), 0x0101);
    let (_dir, mut good) = archives(&[(MIDDLE, &ds)], &[(SUB, &sub), (PREST, &prest)]);
    let result = border.apply_border_middle(&mut good).unwrap();
    let mut callbacks = CALLBACKS;
    callbacks[7][4] = 4;
    assert_eq!(result.callbacks.as_slice(), &callbacks);
    assert_eq!(result.order.as_slice(), &ORDER);
    assert_eq!(result.rejections.as_slice(), &REJECTIONS);
    assert_eq!(
        (result.group_index, result.origin, result.variant),
        (5, [2, 1], 2)
    );
    let mut preset = PRESET;
    preset[2 * 12 + 3] = 4;
    assert_eq!(border.preset(), &preset);
    assert_eq!(border.outdoor(), &OUTDOOR);
    assert_eq!(
        border.level_seed(),
        &Seed::from_words(0x8194_4ce4, 0x3d1e_756c)
    );
    assert_eq!(controls(&border), saved);
    assert_eq!(&border.writes()[..writes.len()], writes.as_slice());
    let appended: Vec<_> = callbacks
        .iter()
        .filter(|r| r[4] != 0)
        .map(|r| [r[0], r[1], r[4], 0])
        .collect();
    assert_eq!(&border.writes()[writes.len()..], appended.as_slice());
}
