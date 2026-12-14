//! Check 41 Act II and III side dungeons across map seeds `0..5`, including lairs
//! and sewers. Compare [`generate_indoor_level`] and [`generate_indoor_level_cached`]
//! against the same expected layouts.

use std::path::PathBuf;

use crate::data_source::DataSource;

use super::{
    generate_indoor_level, generate_indoor_level_cached, maze_vectors::ExpectedMazeLevel,
    maze_tests::layout_seeds,
    side_vectors::EXPECTED_SIDE_DUNGEONS, tile_stage::MazeStageCache, MazeLevel,
};

const TEST_DATA_ENV: &str = "D2_SERVER_TEST_DATA";

fn open_archives() -> Option<DataSource> {
    let dir = std::env::var_os(TEST_DATA_ENV).map(PathBuf::from)?;
    Some(DataSource::open_legacy(&dir, true).expect("open legacy archives"))
}

fn compare(path: &str, level: &MazeLevel, case: &ExpectedMazeLevel, cache: &MazeStageCache) -> Vec<String> {
    let (level_seed, room_seeds) = layout_seeds(case, cache);
    let at = format!("{path} level {:#x} seed {}", case.level, case.seed);
    let mut errors = Vec::new();
    let mut check = |what: &str, ok: bool, detail: String| {
        if !ok {
            errors.push(format!("{at}: {what}: {detail}"));
        }
    };
    check(
        "drlg start seed",
        level.drlg_start_seed == case.drlg_start_seed,
        format!(
            "{:#x} != {:#x}",
            level.drlg_start_seed, case.drlg_start_seed
        ),
    );
    check(
        "origin",
        level.origin == case.origin,
        format!("{:?} != {:?}", level.origin, case.origin),
    );
    check(
        "size",
        level.size == case.size,
        format!("{:?} != {:?}", level.size, case.size),
    );
    check(
        "level seed",
        level.level_seed.words() == level_seed,
        format!("{:x?} != {:x?}", level.level_seed.words(), level_seed),
    );
    check(
        "warp coords",
        level.warp_coords == case.warp_coords,
        format!("{:?} != {:?}", level.warp_coords, case.warp_coords),
    );
    check(
        "room count",
        level.rooms.len() == case.rooms.len(),
        format!("{} != {}", level.rooms.len(), case.rooms.len()),
    );
    for (index, (got, want)) in level.rooms.iter().zip(case.rooms).enumerate() {
        let fields = [
            ("origin", got.origin == want.origin),
            ("size", got.size == want.size),
            ("preset def", got.preset_def == want.def),
            ("file slot", got.file_slot == want.file),
            ("chunk", got.chunk == want.chunk),
            ("flags", got.flags == want.flags),
            ("dt1 mask", got.dt1_mask == want.dt1_mask),
            ("initial seed", got.initial_seed == room_seeds[index]),
        ];
        for (name, ok) in fields {
            check(
                &format!("room {index} {name}"),
                ok,
                format!(
                    "got origin {:?} size {:?} def {} file {} chunk {:?} flags {:#x} mask {:#x} seed {:#x}; want origin {:?} size {:?} def {} file {} chunk {:?} flags {:#x} mask {:#x} seed {:#x}",
                    got.origin, got.size, got.preset_def, got.file_slot, got.chunk, got.flags, got.dt1_mask, got.initial_seed,
                    want.origin, want.size, want.def, want.file, want.chunk, want.flags, want.dt1_mask, room_seeds[index]
                ),
            );
        }
    }
    errors
}

#[test]
fn act2_and_act3_side_dungeons_match_expected_layout() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping side dungeon generation test: {TEST_DATA_ENV} not set");
        return;
    };
    assert_eq!(EXPECTED_SIDE_DUNGEONS.len(), 41 * 5, "41 levels x 5 seeds");
    let mut cache = MazeStageCache::new(&mut archives).expect("maze stage cache");
    let mut errors = Vec::new();
    for case in EXPECTED_SIDE_DUNGEONS {
        match generate_indoor_level(&mut archives, case.seed, 0, case.level) {
            Ok(level) => errors.extend(compare("uncached", &level, case, &cache)),
            Err(err) => errors.push(format!(
                "uncached level {:#x} seed {}: {err}",
                case.level, case.seed
            )),
        }
        match generate_indoor_level_cached(&mut archives, &mut cache, case.seed, 0, case.level) {
            Ok(level) => errors.extend(compare("cached", &level, case, &cache)),
            Err(err) => errors.push(format!(
                "cached level {:#x} seed {}: {err}",
                case.level, case.seed
            )),
        }
    }
    let shown: Vec<&String> = errors.iter().take(40).collect();
    assert!(
        errors.is_empty(),
        "{} mismatches:\n{}",
        errors.len(),
        shown
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}
