//! Check [`PrimaryBorder::generate`] against the scripted seed-3 passes and compare other
//! placements through [`dump_line`].

use super::{
    PrimaryBorder,
    fill_tests::{after_border_border, installed},
    wild_vectors::EXPECTED_MOORS,
    wild_vectors_plains::EXPECTED_PLAINS,
    wild_vectors_wood_marsh::{EXPECTED_WOOD_MARSH, EXPECTED_WOOD_MARSH_DIRECTIONS},
    wild_vectors_stony::{EXPECTED_STONY, EXPECTED_STONY_DIRECTIONS},
    wild_vectors_tamoe::{EXPECTED_TAMOE, EXPECTED_TAMOE_DIRECTIONS},
};
use std::fmt::Write as _;

fn generated(seed: u32) -> std::io::Result<PrimaryBorder> {
    let mut data = installed();
    let (mut border, _) = PrimaryBorder::generate(&mut data, seed, 0)?;
    border.link_outdoor_room_exits()?;
    border.spawn_level_presets(&mut data)?;
    Ok(border)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_general_generator_reproduces_the_scripted_moor_of_map_seed_3() {
    let mut data = installed();
    let mut scripted = after_border_border(&mut data);
    let (mut general, start) = PrimaryBorder::generate(&mut data, 3, 0).unwrap();
    assert_eq!(
        (start.direction, start.town_origin, start.moor_origin, start.drlg_start_seed),
        (1, [864, 912], Some([920, 904]), 0x4053_b4e9)
    );
    assert_eq!(general.vertices(), scripted.vertices());
    assert_eq!(general.vis(), scripted.vis());
    assert_eq!(general.preset(), scripted.preset());
    assert_eq!(general.link(), scripted.link());
    assert_eq!(general.outdoor(), scripted.outdoor());
    assert_eq!(general.misc(), scripted.misc());
    assert_eq!(general.cycles(), scripted.cycles());
    assert_eq!(general.level_seed(), scripted.level_seed());
    assert_eq!(general.wilderness_flags(), scripted.wilderness_flags());

    let a = scripted.link_outdoor_room_exits().unwrap().clone();
    let b = general.link_outdoor_room_exits().unwrap().clone();
    assert_eq!(a, b);
    let a = scripted.spawn_level_presets(&mut data).unwrap().clone();
    let b = general.spawn_level_presets(&mut data).unwrap().clone();
    assert_eq!(a, b);
    assert_eq!(general.preset(), scripted.preset());
    assert_eq!(general.outdoor(), scripted.outdoor());
    assert_eq!(general.link(), scripted.link());
    assert_eq!(general.level_seed(), scripted.level_seed());
}

/// Cover all four town directions, both orientations and each flag set seen across 300 seeds.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_general_generator_matches_expected_layout_for_every_seed_class() {
    let mut data = installed();
    for case in EXPECTED_MOORS {
        let (mut border, start) = PrimaryBorder::generate(&mut data, case.seed, 0).unwrap();
        let seed = case.seed;
        assert_eq!(
            (start.direction, start.town_origin, start.moor_origin, start.drlg_start_seed),
            (case.town_direction, case.town_origin, Some(case.moor_origin), case.drlg_start_seed),
            "seed {seed}"
        );
        assert_eq!((border.dimensions(), border.wilderness_flags()), (case.size, case.flags), "seed {seed}");
        assert_eq!(border.vertices(), case.vertices, "seed {seed}");
        let links = border.link_outdoor_room_exits().unwrap();
        let points = |p: &[super::exit_links::ExitPoint]| p.iter().map(|e| [e.x, e.y, i32::from(e.kind)]).collect::<Vec<_>>();
        assert_eq!(points(&links.exits), case.exits, "seed {seed}");
        assert_eq!(points(&links.targets), case.targets, "seed {seed}");
        border.spawn_level_presets(&mut data).unwrap();
        assert_eq!(border.preset(), case.preset, "seed {seed}");
        assert_eq!(border.outdoor(), case.outdoor, "seed {seed}");
        assert_eq!(border.link(), case.link, "seed {seed}");
        assert_eq!(border.level_seed().words(), case.seed_words, "seed {seed}");
    }
}

/// Check one Cold Plains case per connection layout in seeds `0..200`, including waypoint
/// placement.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_cold_plains_generator_matches_expected_layout_for_every_orth_layout() {
    let mut data = installed();
    for case in EXPECTED_PLAINS {
        let seed = case.seed;
        let (mut border, _) = PrimaryBorder::generate_level(&mut data, seed, 0, 3).unwrap();
        assert_eq!(border.level_id(), 3);
        assert_eq!(border.level_rect(), (case.origin, [case.size[0] as i32 * 8, case.size[1] as i32 * 8]), "seed {seed}");
        assert_eq!((border.dimensions(), border.vis()), (case.size, &case.vis), "seed {seed}");
        assert_eq!(border.orths(), case.orths, "seed {seed}");
        assert_eq!(border.vertices(), case.vertices, "seed {seed}");
        let links = border.link_outdoor_room_exits().unwrap();
        let points = |p: &[super::exit_links::ExitPoint]| p.iter().map(|e| [e.x, e.y, i32::from(e.kind)]).collect::<Vec<_>>();
        assert_eq!(points(&links.exits), case.exits, "seed {seed}");
        assert_eq!(points(&links.targets), case.targets, "seed {seed}");
        let presets = border.spawn_level_presets(&mut data).unwrap().clone();
        assert_eq!(presets.waypoint, Some(case.waypoint), "seed {seed}");
        assert_eq!(presets.shrines, case.shrines, "seed {seed}");
        assert_eq!(border.wilderness_flags(), case.flags, "seed {seed}");
        assert_eq!(border.preset(), case.preset, "seed {seed}");
        assert_eq!(border.outdoor(), case.outdoor, "seed {seed}");
        assert_eq!(border.link(), case.link, "seed {seed}");
        assert_eq!(border.level_seed().words(), case.seed_words, "seed {seed}");
    }
}

/// Check Stony Field junction flags, corner fill, directional borders, cave 0x33, waypoint and
/// presets. Use two seeds per layout and flag set, then check room coverage.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_stony_field_generator_matches_expected_layout_for_every_orth_layout() {
    let mut data = installed();
    for (case, directions) in EXPECTED_STONY.iter().zip(EXPECTED_STONY_DIRECTIONS) {
        let seed = case.seed;
        let (mut border, _) = PrimaryBorder::generate_level(&mut data, seed, 0, 4).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert_eq!(border.level_id(), 4);
        assert_eq!(border.level_rect(), (case.origin, [case.size[0] as i32 * 8, case.size[1] as i32 * 8]), "seed {seed}");
        assert_eq!((border.dimensions(), border.vis()), (case.size, &case.vis), "seed {seed}");
        assert_eq!(border.orths(), case.orths, "seed {seed}");
        assert_eq!(border.vertices(), case.vertices, "seed {seed}");
        assert_eq!(border.directions(), *directions, "seed {seed}");
        let links = border.link_outdoor_room_exits().unwrap();
        let points = |p: &[super::exit_links::ExitPoint]| p.iter().map(|e| [e.x, e.y, i32::from(e.kind)]).collect::<Vec<_>>();
        assert_eq!(points(&links.exits), case.exits, "seed {seed}");
        assert_eq!(points(&links.targets), case.targets, "seed {seed}");
        let presets = border.spawn_level_presets(&mut data).unwrap().clone();
        assert_eq!(presets.waypoint, Some(case.waypoint), "seed {seed}");
        assert_eq!(presets.shrines, case.shrines, "seed {seed}");
        assert_eq!(border.wilderness_flags(), case.flags, "seed {seed}");
        assert_eq!(border.preset(), case.preset, "seed {seed}");
        assert_eq!(border.outdoor(), case.outdoor, "seed {seed}");
        assert_eq!(border.link(), case.link, "seed {seed}");
        assert_eq!(border.level_seed().words(), case.seed_words, "seed {seed}");
        rooms_tile_the_level(&mut data, border, seed);
    }
}

/// Check second-list placement and backtracking for Dark Wood and Black Marsh, including direction
/// flags and the two 16x16 presets. Use two seeds per level, layout and flag set, then check room
/// coverage.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_dark_wood_and_black_marsh_generators_match_expected_layout() {
    let mut data = installed();
    for (case, &(level, directions)) in EXPECTED_WOOD_MARSH.iter().zip(EXPECTED_WOOD_MARSH_DIRECTIONS) {
        let seed = case.seed;
        let (mut border, _) = PrimaryBorder::generate_level(&mut data, seed, 0, level).unwrap_or_else(|e| panic!("level {level} seed {seed}: {e}"));
        assert_eq!(border.level_id(), level);
        assert_eq!(border.level_rect(), (case.origin, [case.size[0] as i32 * 8, case.size[1] as i32 * 8]), "level {level} seed {seed}");
        assert_eq!((border.dimensions(), border.vis()), (case.size, &case.vis), "level {level} seed {seed}");
        assert_eq!(border.orths(), case.orths, "level {level} seed {seed}");
        assert_eq!(border.vertices(), case.vertices, "level {level} seed {seed}");
        assert_eq!(border.directions(), directions, "level {level} seed {seed}");
        let links = border.link_outdoor_room_exits().unwrap();
        let points = |p: &[super::exit_links::ExitPoint]| p.iter().map(|e| [e.x, e.y, i32::from(e.kind)]).collect::<Vec<_>>();
        assert_eq!(points(&links.exits), case.exits, "level {level} seed {seed}");
        assert_eq!(points(&links.targets), case.targets, "level {level} seed {seed}");
        let presets = border.spawn_level_presets(&mut data).unwrap().clone();
        assert_eq!(presets.waypoint, Some(case.waypoint), "level {level} seed {seed}");
        assert_eq!(presets.shrines, case.shrines, "level {level} seed {seed}");
        assert_eq!(border.wilderness_flags(), case.flags, "level {level} seed {seed}");
        assert_eq!(border.preset(), case.preset, "level {level} seed {seed}");
        assert_eq!(border.outdoor(), case.outdoor, "level {level} seed {seed}");
        assert_eq!(border.link(), case.link, "level {level} seed {seed}");
        assert_eq!(border.level_seed().words(), case.seed_words, "level {level} seed {seed}");
        rooms_tile_the_level(&mut data, border, seed);
    }
}

/// Check Tamoe Highland and Burial Grounds with two seeds per level, layout and flag set. Only the
/// highland gets secondary borders, caves, exit links and shrines. Neither gets a waypoint.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_tamoe_highland_and_burial_grounds_generators_match_expected_layout() {
    let mut data = installed();
    for (case, &(level, directions)) in EXPECTED_TAMOE.iter().zip(EXPECTED_TAMOE_DIRECTIONS) {
        let seed = case.seed;
        let (mut border, _) = PrimaryBorder::generate_level(&mut data, seed, 0, level).unwrap_or_else(|e| panic!("level {level} seed {seed}: {e}"));
        assert_eq!(border.level_id(), level);
        assert_eq!(border.level_rect(), (case.origin, [case.size[0] as i32 * 8, case.size[1] as i32 * 8]), "level {level} seed {seed}");
        assert_eq!((border.dimensions(), border.vis()), (case.size, &case.vis), "level {level} seed {seed}");
        assert_eq!(border.orths(), case.orths, "level {level} seed {seed}");
        assert_eq!(border.vertices(), case.vertices, "level {level} seed {seed}");
        assert_eq!(border.directions(), directions, "level {level} seed {seed}");
        let links = border.link_outdoor_room_exits().unwrap();
        let points = |p: &[super::exit_links::ExitPoint]| p.iter().map(|e| [e.x, e.y, i32::from(e.kind)]).collect::<Vec<_>>();
        assert_eq!(points(&links.exits), case.exits, "level {level} seed {seed}");
        assert_eq!(points(&links.targets), case.targets, "level {level} seed {seed}");
        let presets = border.spawn_level_presets(&mut data).unwrap().clone();
        assert_eq!(presets.waypoint, None, "level {level} seed {seed}");
        assert_eq!(presets.shrines, case.shrines, "level {level} seed {seed}");
        assert_eq!(border.wilderness_flags(), case.flags, "level {level} seed {seed}");
        assert_eq!(border.preset(), case.preset, "level {level} seed {seed}");
        assert_eq!(border.outdoor(), case.outdoor, "level {level} seed {seed}");
        assert_eq!(border.link(), case.link, "level {level} seed {seed}");
        assert_eq!(border.level_seed().words(), case.seed_words, "level {level} seed {seed}");
        rooms_tile_the_level(&mut data, border, seed);
    }
}

/// `plan_rooms` and the tile stage place rooms inside the level rectangle without overlap.
fn rooms_tile_the_level(data: &mut crate::preset_resources::DataSource, border: PrimaryBorder, seed: u32) {
    let rooms = border.plan_rooms(data).unwrap_or_else(|error| panic!("seed {seed}: {error}"));
    let stage = border.room_tile_stage(&rooms, data).unwrap_or_else(|error| panic!("seed {seed}: {error}"));
    let (origin, size) = border.level_rect();
    let mut covered = vec![false; (size[0] * size[1]) as usize];
    for room in &stage.rooms {
        for y in room.origin[1]..room.origin[1] + room.size[1] {
            for x in room.origin[0]..room.origin[0] + room.size[0] {
                let [lx, ly] = [x - origin[0], y - origin[1]];
                assert!((0..size[0]).contains(&lx) && (0..size[1]).contains(&ly), "seed {seed}: room outside the level");
                let cell = &mut covered[(ly * size[0] + lx) as usize];
                assert!(!*cell, "seed {seed}: overlapping rooms");
                *cell = true;
            }
        }
    }
    assert!(covered.iter().any(|&c| c), "seed {seed}: no rooms");
}

/// One JSON line per seed: the grids and seeds after the level presets, or the refusal.
fn dump_line(seed: u32) -> String {
    let mut line = format!("{{\"seed\": {seed}");
    match generated(seed) {
        Err(error) => write!(line, ", \"error\": {:?}", error.to_string()).unwrap(),
        Ok(b) => {
            let [w, h] = b.dimensions();
            let (low, high) = b.level_seed().words();
            write!(line, ", \"size\": [{w}, {h}], \"flags\": {}, \"seed_words\": [{low}, {high}]", b.wilderness_flags()).unwrap();
            write!(line, ", \"vertices\": {:?}", b.vertices()).unwrap();
            write!(line, ", \"preset\": {:?}, \"outdoor\": {:?}, \"link\": {:?}", b.preset(), b.outdoor(), b.link()).unwrap();
            write!(line, ", \"writes\": {:?}", b.writes()).unwrap();
            let links = b.exit_links().unwrap();
            let points = |p: &[super::exit_links::ExitPoint]| p.iter().map(|e| [e.x, e.y, i32::from(e.kind)]).collect::<Vec<_>>();
            write!(line, ", \"exits\": {:?}, \"targets\": {:?}", points(&links.exits), points(&links.targets)).unwrap();
            let cells: Vec<_> = links.paths.iter().map(|p| p.cells.clone().unwrap_or_default()).collect();
            let vertices: Vec<_> = links.paths.iter().map(|p| p.vertices.clone()).collect();
            write!(line, ", \"cells\": {cells:?}, \"path_vertices\": {vertices:?}").unwrap();
            let presets = b.level_preset_result().unwrap();
            write!(line, ", \"shrines\": {:?}, \"stamps\": {:?}", presets.shrines, presets.stamps).unwrap();
        }
    }
    line.push('}');
    line
}

/// Write one [`dump_line`] record per seed in the requested range.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn dump_general_moors() {
    let Some(path) = std::env::var_os("RR_WORLD9_DUMP") else {
        return;
    };
    let range = std::env::var("RR_WORLD9_SEEDS").unwrap_or_else(|_| "0..64".into());
    let (first, last) = range.split_once("..").unwrap();
    let mut out = String::new();
    let mut refused = std::collections::BTreeMap::<String, u32>::new();
    for seed in first.parse::<u32>().unwrap()..last.parse::<u32>().unwrap() {
        let line = dump_line(seed);
        if let Some((_, reason)) = line.split_once("\"error\": ") {
            *refused.entry(reason.to_owned()).or_default() += 1;
        }
        out.push_str(&line);
        out.push('\n');
    }
    std::fs::write(path, out).unwrap();
    eprintln!("refusals: {refused:#?}");
}

/// Probe: every seed through rooms and the tile stage, activating each room.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn probe_general_stage() {
    let Ok(range) = std::env::var("RR_WORLD9_PROBE") else { return };
    let (first, last) = range.split_once("..").unwrap();
    let mut data = installed();
    let mut tally = std::collections::BTreeMap::<String, Vec<String>>::new();
    for seed in first.parse::<u32>().unwrap()..last.parse::<u32>().unwrap() {
        let result = (|| -> std::io::Result<Vec<String>> {
            let mut border = generated(seed)?;
            let rooms = border.plan_rooms(&mut data)?;
            let mut stage = border.room_tile_stage(&rooms, &mut data)?;
            let mut errors = Vec::new();
            for room in 0..stage.rooms.len() {
                if let Err(e) = stage.activate(room) {
                    errors.push(format!("room {room}: {e}"));
                }
            }
            let _ = &mut border;
            Ok(errors)
        })();
        match result {
            Err(e) => tally.entry(e.to_string()).or_default().push(format!("{seed}")),
            Ok(errors) if errors.is_empty() => tally.entry("ok".into()).or_default().push(format!("{seed}")),
            Ok(errors) => {
                for e in errors {
                    tally.entry(e.split_once(": ").unwrap().1.to_owned()).or_default().push(format!("{seed}/{e}"));
                }
            }
        }
    }
    for (k, v) in &tally {
        eprintln!("{k}: {} {:?}", v.len(), &v[..v.len().min(12)]);
    }
}

/// Cold Plains rooms cover the level without overlap. Seeds 13 and 77 place Cott4A.ds1, where
/// recorded level draws decide whether to keep monster 833.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_cold_plains_rooms_tile_the_level() {
    let mut data = installed();
    for seed in [0u32, 1, 2, 3, 13, 77] {
        let (mut border, _) = PrimaryBorder::generate_level(&mut data, seed, 0, 3).unwrap();
        border.link_outdoor_room_exits().unwrap();
        border.spawn_level_presets(&mut data).unwrap();
        let rooms = border.plan_rooms(&mut data).unwrap();
        let stage = border.room_tile_stage(&rooms, &mut data).unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let (origin, size) = border.level_rect();
        let mut covered = vec![false; (size[0] * size[1]) as usize];
        for room in &stage.rooms {
            for y in room.origin[1]..room.origin[1] + room.size[1] {
                for x in room.origin[0]..room.origin[0] + room.size[0] {
                    let [lx, ly] = [x - origin[0], y - origin[1]];
                    assert!((0..size[0]).contains(&lx) && (0..size[1]).contains(&ly), "seed {seed}: room outside the level");
                    let cell = &mut covered[(ly * size[0] + lx) as usize];
                    assert!(!*cell, "seed {seed}: overlapping rooms");
                    *cell = true;
                }
            }
        }
    }
}

/// Tamoe Highland gets secondary borders, exits and five shrines without a waypoint. Its double
/// decoration 0x30 precedes 0x2b and 0x1f, with no circles. Burial Grounds keeps its primary
/// border, skips exits and shrines, and stamps 0x6c at (1, 1).
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_tamoe_highland_and_burial_grounds_generators_follow_the_source_gates() {
    let mut data = installed();
    for seed in [3u32, 0, 1, 2, 4, 5, 6, 7, 8, 9, 10, 11] {
        let (mut tamoe, _) = PrimaryBorder::generate_level(&mut data, seed, 0, 7).unwrap_or_else(|e| panic!("tamoe seed {seed}: {e}"));
        assert_eq!(tamoe.level_id(), 7);
        assert!(!tamoe.link_outdoor_room_exits().unwrap().exits.is_empty(), "tamoe seed {seed}: exits");
        let presets = tamoe.spawn_level_presets(&mut data).unwrap().clone();
        assert_eq!(presets.waypoint, None, "tamoe seed {seed}");
        assert_eq!(presets.shrines.len(), 5, "tamoe seed {seed}");
        assert!(presets.stamps.iter().all(|s| s[2] != 0x1d && s[2] != 0x1e), "tamoe seed {seed}: circles");
        rooms_tile_the_level(&mut data, tamoe, seed);

        let (mut burial, _) = PrimaryBorder::generate_level(&mut data, seed, 0, 0x11).unwrap_or_else(|e| panic!("burial seed {seed}: {e}"));
        assert_eq!(burial.level_id(), 0x11);
        assert!(burial.link_outdoor_room_exits().unwrap().exits.is_empty(), "burial seed {seed}: exits");
        let presets = burial.spawn_level_presets(&mut data).unwrap().clone();
        assert_eq!((presets.waypoint, presets.shrines.len()), (None, 0), "burial seed {seed}");
        assert_eq!(presets.stamps, vec![[1, 1, 0x6c, 0]], "burial seed {seed}");
        rooms_tile_the_level(&mut data, burial, seed);
    }
}

/// Tamoe Highland links to the Monastery Gate (0x1a) with an exit at (+27, +13) of its rectangle
/// in orth order, interleaved with the town exit when present.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn tamoe_highland_exit_list_includes_the_monastery_gate() {
    let mut data = installed();
    let mut gates = 0;
    for seed in 0..24u32 {
        let (mut border, _) = PrimaryBorder::generate_level(&mut data, seed, 0, 7).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        let mut expected = Vec::new();
        for orth in &border.placement.orths {
            let [x, y] = orth.rect.origin;
            match orth.level {
                1 => {
                    let [dx, dy] = [[0x3b, 0x13], [0x1d, 0x23], [4, 0x16], [0x1d, 3]][usize::from(orth.direction)];
                    expected.push([x + dx, y + dy, i32::from(orth.direction)]);
                }
                0x1a => {
                    gates += 1;
                    expected.push([x + 27, y + 13, 1]);
                }
                _ => {}
            }
        }
        let links = border.link_outdoor_room_exits().unwrap();
        let exits: Vec<_> = links.exits.iter().map(|e| [e.x, e.y, i32::from(e.kind)]).collect();
        assert_eq!(&exits[..expected.len()], expected.as_slice(), "seed {seed}");
    }
    assert!(gates > 0, "no seed placed the Monastery Gate orth");
}

/// Count border-opening cells (flag 0x400) per DS1 file slot.
fn opening_cells_by_slot(border: &PrimaryBorder, slot: u32) -> usize {
    border.outdoor().iter().filter(|&&cell| cell & 0x400 != 0 && (cell >> 16) & 0xf == slot).count()
}

/// Burial Grounds writes its straight-border opening into file slot 4 and every other Act I
/// wilderness level into file slot 3.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn only_burial_grounds_uses_file_slot_four_for_its_border_opening() {
    let mut data = installed();
    let mut seen_slot3 = [0usize; 8];
    for seed in 0..24u32 {
        for level in [3, 4, 5, 6, 7, 0x11] {
            let (border, _) = PrimaryBorder::generate_level(&mut data, seed, 0, level).unwrap_or_else(|e| panic!("level {level} seed {seed}: {e}"));
            let (slot3, slot4) = (opening_cells_by_slot(&border, 3), opening_cells_by_slot(&border, 4));
            if level == 0x11 {
                assert_eq!((slot3, slot4 > 0), (0, true), "burial grounds seed {seed}");
            } else {
                assert_eq!(slot4, 0, "level {level} seed {seed}");
                seen_slot3[level as usize] += slot3;
            }
        }
    }
    assert!(seen_slot3[3..8].iter().all(|&n| n > 0), "every other level opens in slot 3: {seen_slot3:?}");
}
