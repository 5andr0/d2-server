//! Check [`PrimaryBorder::generate_jungle_level`] with two seeds per combination of level, size,
//! connections, jungle interlink and special count from seeds `0..200`.

use super::{PrimaryBorder, fill_tests::installed, jungle_vectors::EXPECTED_JUNGLE};

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_act3_outdoor_levels_match_expected_layout_for_every_layout_class() {
    let mut data = installed();
    let mut failures = Vec::new();
    for case in EXPECTED_JUNGLE {
        let (seed, level) = (case.seed, case.level);
        let label = format!("level {level:#x} seed {seed}");
        let (border, act) = match PrimaryBorder::generate_jungle_level(&mut data, seed, 0, level) {
            Ok(generated) => generated,
            Err(error) => {
                failures.push(format!("{label}: {error}"));
                continue;
            }
        };
        let mut check = |what: &str, same: bool| {
            if !same {
                failures.push(format!("{label}: {what}"));
            }
        };
        check("start seed", act.start_seed == case.drlg_start_seed);
        check("jungle interlink", act.jungle_interlink == case.jungle_interlink);
        check("rect", border.level_rect().0 == case.origin && border.dimensions() == case.size);
        check("vis", *border.vis() == case.vis && *border.warp() == case.warp);
        let orths: Vec<[i32; 3]> = border
            .placement
            .orths
            .iter()
            .map(|orth| [orth.level, i32::from(orth.direction), i32::from(orth.preset)])
            .collect();
        check("orths", orths == case.orths);
        check("vertices", border.vertices() == case.vertices);
        check("writes", border.writes() == case.writes);
        check("preset", border.preset() == case.preset);
        check("outdoor", border.outdoor() == case.outdoor);
        check("link", border.link() == case.link);
        check("level seed", border.level_seed().words() == case.seed_words);
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        EXPECTED_JUNGLE.len(),
        failures.join("\n")
    );
}

/// Build grids and tiles for every Act III outdoor room across seeds `0..8`.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_act3_outdoor_levels_plan_their_rooms_and_tiles() {
    let mut data = installed();
    let mut failures = Vec::new();
    let mut summary = Vec::new();
    for seed in 0..8 {
        for level in 0x4c..=0x53 {
            let result = (|| -> std::io::Result<(usize, usize)> {
                let (border, _) = PrimaryBorder::generate_jungle_level(&mut data, seed, 0, level)?;
                let rooms = border.plan_rooms(&mut data)?;
                let stage = border.room_tile_stage(&rooms, &mut data)?;
                Ok((rooms.plan.rooms.len(), stage.rooms.len()))
            })();
            match result {
                Ok(counts) => summary.push(format!("{level:#x}/{seed}: {counts:?}")),
                Err(error) => failures.push(format!("level {level:#x} seed {seed}: {error}")),
            }
        }
    }
    println!("{}", summary.join("\n"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Check Kurast Docks rooms, `DockTown3.ds1` units, the Spider Forest link and mode-zero start
/// marker across seeds `0..8`.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn kurast_docks_plans_the_town_file_with_its_start_marker() {
    let mut data = installed();
    let definitions = crate::preset_resources::read_table(&mut data, super::super::LEVEL_DEFS_MEMBER).unwrap();
    let rows = crate::preset_resources::compiled_rows::<{ super::super::LEVEL_DEF_RECORD_SIZE }>(
        &definitions.bytes,
        super::super::LEVEL_DEFS_MEMBER,
    )
    .unwrap()
    .to_vec();
    let mut failures = Vec::new();
    for seed in 0..8 {
        let act = super::jungle::Act3Placement::place(&rows, 0, seed).unwrap();
        match act.plan_kurast_docks(&mut data) {
            Ok(town) => {
                let units = town.plan.preset_units.as_ref().map_or(0, Vec::len);
                assert_eq!(town.plan.town.file_slot, 0);
                assert_eq!(town.plan.vis.iter().filter(|&&v| v == 0x4c).count(), 1);
                println!(
                    "seed {seed}: {} rooms, {units} units, marker {:?} in room {}",
                    town.plan.rooms.len(),
                    town.marker.tile,
                    town.marker.room_index
                );
            }
            Err(error) => failures.push(format!("seed {seed}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
