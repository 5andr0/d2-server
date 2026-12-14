use std::{env, path::PathBuf, process::Command};

use authored_room::{DS1_NAME, FIRST_TILE, authored_character_archives_with_ds1, write_archive};

#[allow(dead_code)]
#[path = "support/authored_room.rs"]
mod authored_room;

fn check_data() -> Command {
    let root = PathBuf::from(
        env::var_os("D2_SERVER_TEST_DATA")
            .expect("set D2_SERVER_TEST_DATA to the install directory"),
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command.arg("check-data").arg("--data-dir").arg(root);
    command
}

#[test]
fn check_data_reports_authored_ds1_object_records_and_errors() {
    fn ds1_objects(version: i32, records: &[[i32; 5]]) -> Vec<u8> {
        // A 1×1 grid with no walls, one floor and the shadow plane.
        let header = [version, 0, 0, 0, 0, 0, 0, records.len() as i32];
        let record_words = if version >= 6 { 5 } else { 4 };
        header
            .into_iter()
            .chain(
                records
                    .iter()
                    .flat_map(|record| record[..record_words].iter().copied()),
            )
            .flat_map(i32::to_le_bytes)
            .collect()
    }

    let records = [[9, 11, 0, 1, 77], [6, -12, -4, 3, -2]];
    let modern = ds1_objects(6, &records);
    let mut zero_flags = records;
    zero_flags[1][4] = 0;
    let zero_flags = ds1_objects(6, &zero_flags);
    let legacy = ds1_objects(5, &records);
    let empty = ds1_objects(6, &[]);
    // Version zero contains five one-cell planes and omits the object table.
    let absent = [0; 32];
    let directory = tempfile::tempdir().unwrap();
    let data: &[(&str, &[u8])] = &[
        ("signed.ds1", &absent),
        ("zero.ds1", &zero_flags),
        ("legacy.ds1", &legacy),
        ("absent.ds1", &absent),
        ("empty.ds1", &empty),
        ("truncated.ds1", &modern[..modern.len() - 1]),
    ];
    let patch: &[(&str, &[u8])] = &[("signed.ds1", &modern)];
    write_archive(directory.path().join("d2data.mpq"), data);
    write_archive(directory.path().join("Patch_D2.mpq"), patch);

    let output = Command::new(env!("CARGO_BIN_EXE_d2-server"))
        .args(["check-data", "--data-dir"])
        .arg(directory.path())
        .args([
            "--classic",
            "--preset-object",
            "1",
            "signed.ds1",
            "absent.ds1",
            "zero.ds1",
            "empty.ds1",
            "legacy.ds1",
            "truncated.ds1",
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            "signed.ds1\tPatch_D2.mpq\t72\tobject=1\tkind=6\tid=-12\tx=-4\ty=3\tflags=-2",
            "zero.ds1\td2data.mpq\t72\tobject=1\tkind=6\tid=-12\tx=-4\ty=3\tflags=0",
            "legacy.ds1\td2data.mpq\t64\tobject=1\tkind=6\tid=-12\tx=-4\ty=3\tflags=-",
        ]
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.lines().collect::<Vec<_>>(),
        [
            "absent.ds1: DS1 object table absent",
            "empty.ds1: DS1 object index out of range",
            "truncated.ds1: truncated DS1 object table",
            "3 member lookup(s) failed",
        ]
    );
}

#[test]
fn check_data_resolves_authored_ds1_anchors_against_the_inspected_collision() {
    // Version 6, 3×2 tiles, no dependencies or walls. Only floor cell (1,1) uses a tile descriptor.
    let header = [6_i32, 2, 1, 0, 0];
    let floor = [0, 0, 0, 0, 0x0050_0002, 0];
    let shadow = [0; 6];
    let objects = [
        [6, -12, 7, 8, -2], // Clear interior subtile.
        [1, 16, 10, 8, 0],  // Exactly on the exclusive east edge.
        [2, 17, 5, 5, 1],   // Blocked top-left subtile.
    ];
    let ds1: Vec<_> = header
        .into_iter()
        .chain(floor)
        .chain(shadow)
        .chain([objects.len() as i32])
        .chain(objects.into_iter().flatten())
        .flat_map(i32::to_le_bytes)
        .collect();
    let mut dt1 = [0_u8; 0x114 + 0x60];
    dt1[..8].copy_from_slice(&[7, 0, 0, 0, 2, 0, 0, 0]);
    dt1[0x10c..0x110].copy_from_slice(&1_i32.to_le_bytes());
    dt1[0x110..0x114].copy_from_slice(&0x114_i32.to_le_bytes());
    dt1[0x12c..0x130].copy_from_slice(&5_i32.to_le_bytes());
    // Collision rows are stored bottom first, so the top-left subtile is byte 20 of the mask.
    dt1[0x114 + 0x28 + 20] = 0x20;

    let directory = tempfile::tempdir().unwrap();
    write_archive(
        directory.path().join("d2data.mpq"),
        &[("anchor.ds1", b"shadowed"), ("anchor.dt1", &dt1)],
    );
    write_archive(
        directory.path().join("Patch_D2.mpq"),
        &[("anchor.ds1", &ds1)],
    );
    let inspect = |index: &str| {
        Command::new(env!("CARGO_BIN_EXE_d2-server"))
            .args(["check-data", "--data-dir"])
            .arg(directory.path())
            .args([
                "--classic",
                "--preset-collision",
                "1",
                "1",
                "--preset-object-anchor",
                index,
                "17",
                "23",
                "32",
                "anchor.ds1",
                "anchor.dt1",
            ])
            .output()
            .unwrap()
    };
    let clear = inspect("0");
    assert!(clear.status.success(), "{clear:?}");
    assert_eq!(
        String::from_utf8_lossy(&clear.stdout).trim_end(),
        concat!(
            "anchor.ds1\tPatch_D2.mpq\t132\tx=1\ty=1\t",
            "collision=2000000000/0000000000/0000000000/0000000000/0000000000\t",
            "object=0\tkind=6\tid=-12\tsource_x=7\tsource_y=8\tflags=-2\tworld_x=87\tworld_y=118",
        )
    );
    for (index, error) in [
        (
            "1",
            "anchor.ds1: DS1 object 1: source subtile is outside the crop",
        ),
        ("2", "anchor.ds1: DS1 object 2: world subtile is blocked"),
    ] {
        let output = inspect(index);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim_end(), error);
    }
}

#[test]
fn check_data_composes_collision_from_authored_preset_resources() {
    // Version 6 with two tiles. Each floor cell needs a different declared DT1 slot.
    let ds1: Vec<_> = [
        6_i32,
        1,
        0,
        0,
        0, // Version, stored dimensions, dependencies, walls.
        0x0050_0002,
        0x0090_0002, // Floors.
        0,
        0, // Shadows.
        1,
        6,
        -12,
        7,
        3,
        -2, // One object in the second tile.
    ]
    .into_iter()
    .flat_map(i32::to_le_bytes)
    .collect();
    let directory = authored_character_archives_with_ds1(&ds1);
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
        command
            .args(["check-data", "--data-dir"])
            .arg(directory.path())
            .arg("--classic");
        command
    };
    let inspect = |arguments: &[&str]| command().args(arguments).output().unwrap();
    let selected = |level_type: &str, slot: &str, x: &str, suffix: &[&str]| {
        command()
            .args([
                "--preset-resources",
                "2",
                level_type,
                slot,
                "--preset-collision",
                x,
                "0",
            ])
            .args(suffix)
            .output()
            .unwrap()
    };

    let resources = inspect(&["--preset-resources", "2", "0", "4"]);
    assert!(resources.status.success(), "{resources:?}");
    let resource_rows = std::str::from_utf8(&resources.stdout).unwrap();
    assert_eq!(resource_rows.lines().count(), 7);
    assert_eq!(
        resource_rows.lines().next(),
        Some("preset\tdef=2\tlevel_type=0\tfile_slot=4\tfiles=0\tdt1_mask=0x0000000a")
    );

    let expected = format!(
        "{DS1_NAME}\tPatch_D2.mpq\t60\tx=0\ty=0\tcollision=8000000000/0000000000/0000000000/0000000000/0000000000"
    );
    for output in [
        selected("0", "4", "0", &[]),
        inspect(&["--preset-collision", "0", "0", DS1_NAME, FIRST_TILE]),
    ] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap().trim_end(),
            expected
        );
    }

    let anchor = selected(
        "0",
        "4",
        "1",
        &["--preset-object-anchor", "0", "17", "23", "128"],
    );
    assert!(anchor.status.success(), "{anchor:?}");
    assert_eq!(
        std::str::from_utf8(&anchor.stdout).unwrap().trim_end(),
        format!(
            concat!(
                "{}\tPatch_D2.mpq\t60\tx=1\ty=0\t",
                "collision=0000000000/0000000000/0000000000/0000000000/0000000000\t",
                "object=0\tkind=6\tid=-12\tsource_x=7\tsource_y=3\tflags=-2\tworld_x=87\tworld_y=118"
            ),
            DS1_NAME
        )
    );

    let outside = format!("{DS1_NAME}: DS1 cell (2,0): DS1 crop out of range");
    let refused: &[(&str, &str, &str, &[&str], &str)] = &[
        (
            "0",
            "0",
            "0",
            &[],
            r#"data\global\excel\lvlprest.bin from d2data.mpq, ordinal 2, slot 0 contains the literal "0""#,
        ),
        (
            "0",
            "6",
            "0",
            &[],
            r"data\global\excel\lvlprest.bin ordinal 2 has no physical variant slot 6",
        ),
        (
            "1",
            "4",
            "0",
            &[],
            r"data\global\excel\lvltypes.bin ordinal 1 is outside 1 records",
        ),
        (
            "0",
            "4",
            "0",
            &[DS1_NAME],
            "--preset-resources does not accept archive member paths",
        ),
        ("0", "4", "2", &[], &outside),
    ];
    for &(level_type, slot, x, suffix, reason) in refused {
        let output = selected(level_type, slot, x, suffix);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(
            std::str::from_utf8(&output.stderr).unwrap().trim_end(),
            reason
        );
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn check_data_reports_installed_ds1_metadata_only_on_request() {
    const FOUND: &str = r"data\global\tiles\Act1\Town\TownN1.DS1";
    const MISSING: &str = r"data\global\tiles\d2-server-fixture-nonexistent.ds1";
    let plain = check_data().arg(FOUND).output().unwrap();
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let plain = String::from_utf8(plain.stdout).unwrap();
    let mut columns = plain.trim_end().split('\t');
    assert_eq!(columns.next(), Some(FOUND));
    assert!(columns.next().unwrap().eq_ignore_ascii_case("d2data.mpq"));
    assert_eq!(columns.collect::<Vec<_>>(), ["57652"]);

    let details = check_data()
        .args(["--preset-metadata", FOUND, MISSING])
        .output()
        .unwrap();
    assert!(!details.status.success());
    let stdout = String::from_utf8(details.stdout).unwrap();
    assert_eq!(
        stdout.trim_end(),
        format!(
            "{}\tversion=18\twidth=57\theight=41\tact=0\ttag=0\tdependencies=8",
            plain.trim_end()
        )
    );
    let stderr = String::from_utf8(details.stderr).unwrap();
    let missing_message = format!("{MISSING}: missing from the configured archives");
    // PKLib can report decoded sector headers before the CLI diagnostics.
    let diagnostics = stderr
        .lines()
        .skip_while(|line| line.starts_with("PKLib MPQ header detected: "));
    assert_eq!(
        diagnostics.collect::<Vec<_>>(),
        [missing_message.as_str(), "1 member lookup(s) failed"]
    );
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn check_data_reports_installed_ds1_grid_and_object_layout() {
    const FOUND: &str = r"data\global\tiles\Act1\Town\TownN1.DS1";
    let details = check_data()
        .args(["--preset-layout", FOUND])
        .output()
        .unwrap();
    assert!(
        details.status.success(),
        "{}",
        String::from_utf8_lossy(&details.stderr)
    );
    let stdout = String::from_utf8(details.stdout).unwrap();
    let mut columns = stdout.trim_end().split('\t');
    assert_eq!(columns.next(), Some(FOUND));
    assert!(columns.next().unwrap().eq_ignore_ascii_case("d2data.mpq"));
    assert_eq!(
        columns.collect::<Vec<_>>(),
        [
            "57652",
            "version=18",
            "width=57",
            "height=41",
            "act=0",
            "tag=0",
            "dependencies=8",
            "wall_layers=2",
            "floor_layers=1",
            "shadow_layers=1",
            "tag_layers=0",
            "layer_order=wall+orientation,floor,shadow",
            "plane_bytes=9348",
            "grid_offset=400",
            "grid_end=56488",
            "objects=41",
            "objects_offset=56492",
            "objects_end=57312",
        ]
    );

    let cell = check_data()
        .args(["--preset-cell", "4", "7", "9", FOUND])
        .output()
        .unwrap();
    assert!(
        cell.status.success(),
        "{}",
        String::from_utf8_lossy(&cell.stderr)
    );
    let stdout = String::from_utf8(cell.stdout).unwrap();
    let mut columns = stdout.trim_end().split('\t');
    assert_eq!(columns.next(), Some(FOUND));
    assert!(columns.next().unwrap().eq_ignore_ascii_case("d2data.mpq"));
    assert_eq!(
        columns.collect::<Vec<_>>(),
        [
            "57652",
            "plane=4",
            "x=7",
            "y=9",
            "offset=39872",
            "value=0x005000c2",
        ]
    );

    const FLOOR: &str = r"data\global\tiles\Act1\Town\Floor.DT1";
    const MISSING_TILE: &str = r"data\global\tiles\d2-server-fixture-nonexistent.dt1";
    let inspect = |x: &str, tiles: &[&str]| {
        check_data()
            .args(["--preset-collision", x, "22", FOUND])
            .args(tiles)
            .output()
            .unwrap()
    };
    let collision = inspect("15", &[FLOOR]);
    assert!(
        collision.status.success(),
        "{}",
        String::from_utf8_lossy(&collision.stderr)
    );
    let stdout = String::from_utf8(collision.stdout).unwrap();
    let mut columns = stdout.trim_end().split('\t');
    assert_eq!(columns.next(), Some(FOUND));
    assert!(columns.next().unwrap().eq_ignore_ascii_case("d2data.mpq"));
    assert_eq!(
        columns.collect::<Vec<_>>(),
        [
            "57652",
            "x=15",
            "y=22",
            "collision=0000000000/0000000000/0101010101/0101010101/0101010101",
        ]
    );

    for (x, tiles, expected) in [
        (
            "15",
            &[MISSING_TILE][..],
            format!("{MISSING_TILE}: missing from the configured archives"),
        ),
        (
            "15",
            &[FLOOR, FLOOR][..],
            format!(
                "{FOUND}: ambiguous DT1 collision descriptors for tile (15,22) with orientation=0, main=5, sub=34"
            ),
        ),
        (
            "57",
            // An out-of-range crop is refused before a missing DT1 is looked up.
            &[MISSING_TILE][..],
            format!("{FOUND}: DS1 cell (57,22): DS1 crop out of range"),
        ),
    ] {
        let refused = inspect(x, tiles);
        assert!(!refused.status.success(), "{refused:?}");
        assert!(refused.stdout.is_empty());
        let stderr = String::from_utf8(refused.stderr).unwrap();
        assert!(stderr.lines().any(|line| line == expected), "{stderr}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn check_data_reports_installed_dt1_collision_record() {
    const FOUND: &str = r"data\global\tiles\Act1\Town\Floor.DT1";
    let details = check_data()
        .args(["--tile-collision-record", "4", FOUND])
        .output()
        .unwrap();
    assert!(
        details.status.success(),
        "{}",
        String::from_utf8_lossy(&details.stderr)
    );
    let stdout = String::from_utf8(details.stdout).unwrap();
    let mut columns = stdout.trim_end().split('\t');
    assert_eq!(columns.next(), Some(FOUND));
    assert!(columns.next().unwrap().eq_ignore_ascii_case("d2data.mpq"));
    assert_eq!(
        columns.collect::<Vec<_>>(),
        [
            "1008003",
            "record=4",
            "orientation=0",
            "main=5",
            "sub=34",
            "rarity=0",
            "collision=0000000000/0000000000/0101010101/0101010101/0101010101",
        ]
    );

    let conflicting_modes = check_data()
        .args(["--preset-metadata", "--tile-collision-record", "4", FOUND])
        .output()
        .unwrap();
    assert!(!conflicting_modes.status.success());
    assert!(conflicting_modes.stdout.is_empty());
    assert_eq!(
        String::from_utf8(conflicting_modes.stderr)
            .unwrap()
            .trim_end(),
        "--preset-metadata and --tile-collision-record cannot be combined"
    );
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn check_data_reports_installed_preset_resources() {
    let inspect = |slot| {
        check_data()
            .args(["--preset-resources", "1", "1", slot])
            .output()
            .unwrap()
    };
    let result = inspect("0");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8(result.stdout).unwrap();
    let mut rows = stdout.lines();
    assert_eq!(
        rows.next(),
        Some("preset\tdef=1\tlevel_type=1\tfile_slot=0\tfiles=0\tdt1_mask=0x000003bf")
    );
    let ds1 = "Act1/Town/TownN1.ds1";
    let mut expected = vec![(
        "ds1",
        ds1,
        r"DATA\GLOBAL\TILES\Act1\Town\TownN1.ds1".to_owned(),
        57652,
        r"data\global\excel\lvlprest.bin from Patch_D2.mpq, ordinal 1, slot 0".to_owned(),
    )];
    expected.extend(
        [
            (0, "Act1/Town/Floor.dt1", 1008003),
            (1, "Act1/Town/Objects.dt1", 661515),
            (2, "Act1/Town/Fence.dt1", 423367),
            (3, "Act1/Outdoors/River.dt1", 316344),
            (4, "Act1/Outdoors/stonewall.dt1", 439569),
            (5, "Act1/Town/trees.dt1", 511673),
            (7, "Act1/Outdoors/Objects.dt1", 338205),
            (8, "Act1/Outdoors/TreeGroups.dt1", 505504),
            (9, "Act1/Outdoors/Bridge.dt1", 448423),
        ]
        .map(|(slot, raw, bytes)| {
            (
                "dt1",
                raw,
                format!(r"DATA\GLOBAL\TILES\{}", raw.replace('/', "\\")),
                bytes,
                format!(
                    r"data\global\excel\lvltypes.bin from Patch_D2.mpq, ordinal 1, slot {slot}"
                ),
            )
        }),
    );
    expected.extend(
        [
            (r"Act1\Outdoors\Blank.dt1", 14268),
            (r"Act1\Barracks\InvisWal.dt1", 173302),
            (r"Act1\Barracks\Warp.dt1", 658158),
        ]
        .map(|(name, bytes)| {
            (
                "dt1",
                "",
                format!(r"DATA\GLOBAL\Tiles\{name}"),
                bytes,
                "shared tile library".to_owned(),
            )
        }),
    );
    for (kind, raw, name, bytes, source) in expected {
        let mut columns = rows.next().unwrap().split('\t');
        assert_eq!(columns.next(), Some(kind));
        assert_eq!(columns.next(), Some(format!("raw={raw:?}").as_str()));
        assert_eq!(columns.next(), Some(format!("member={name:?}").as_str()));
        assert!(
            columns
                .next()
                .unwrap()
                .eq_ignore_ascii_case("archive=d2data.mpq")
        );
        assert_eq!(columns.next(), Some(format!("bytes={bytes}").as_str()));
        assert_eq!(
            columns.next().unwrap().to_ascii_lowercase(),
            format!("source={source}").to_ascii_lowercase(),
        );
        assert_eq!(columns.next(), None);
    }
    assert_eq!(rows.next(), None);

    let refused = inspect("6");
    assert!(!refused.status.success(), "{refused:?}");
    assert!(refused.stdout.is_empty());
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(
        stderr.lines().any(|line| {
            line == r"data\global\excel\lvlprest.bin ordinal 1 has no physical variant slot 6"
        }),
        "{stderr}"
    );
}
