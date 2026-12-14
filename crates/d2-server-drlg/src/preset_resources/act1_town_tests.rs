use std::io::ErrorKind;

use super::{
    DeclarationSource, LEVEL_PRESETS_MEMBER, LEVEL_TYPES_MEMBER, DataSource,
    act1_town::{GameSeeds, load},
    fixtures::write_archive,
};
use crate::{ds1_header::Ds1Plane, seed::Seed};

const LEVEL_DEFS: &str = r"data\global\excel\leveldefs.bin";
const SLOT_ONE: &str = r"DATA\GLOBAL\TILES\generated\plan-west.ds1";
const SLOT_TWO: &str = r"DATA\GLOBAL\TILES\generated\plan-north.ds1";
const TILE_ONE: &str = r"DATA\GLOBAL\TILES\generated\plan-first.dt1";
const TILE_FIVE: &str = r"DATA\GLOBAL\TILES\generated\plan-fifth.dt1";
const DT1_MASK: u32 = (1 << 1) | (1 << 5);
const WRONG_FILE: &str = r"DATA\GLOBAL\TILES\generated\plan-decoy.ds1";
const FIRST_SEED: u32 = 0x0000_0021;
const SECOND_SEED: u32 = 0x8000_010C;
const ANCHOR: [i32; 2] = [320, 704];

fn records(width: usize, count: i32) -> Vec<u8> {
    let mut bytes = vec![0; 4 + width * count as usize];
    put_i32(&mut bytes, 0, count);
    bytes
}

fn put_i32(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn level_definitions(anchor: [i32; 2]) -> Vec<u8> {
    let mut bytes = records(0x9c, 18);
    // Columns are normal, nightmare, and hell respectively. Blood Moor's
    // declared sizes are deliberately different from its orientation sizes.
    for (level, sizes) in [
        (4, [[64, 48], [72, 64], [56, 72]]),
        (3, [[80, 56], [88, 48], [72, 64]]),
        (2, [[1, 1], [2, 2], [3, 3]]),
        (1, [[40, 32], [48, 40], [56, 48]]),
        (17, [[32, 40], [40, 32], [24, 56]]),
    ] {
        let start = 4 + level * 0x9c;
        for (difficulty, [x, y]) in sizes.into_iter().enumerate() {
            put_i32(&mut bytes, start + 0x0c + 4 * difficulty, x);
            put_i32(&mut bytes, start + 0x18 + 4 * difficulty, y);
        }
        let [x, y] = if level == 4 {
            anchor
        } else {
            [20_000, -20_000]
        };
        put_i32(&mut bytes, start + 0x24, x);
        put_i32(&mut bytes, start + 0x28, y);
        put_i32(&mut bytes, start + 0x30, if level == 1 { 2 } else { 3 });
        put_i32(&mut bytes, start + 0x34, 1);
        if level == 1 {
            put_i32(&mut bytes, start + 0x2c, 4);
            for (slot, (vis, warp)) in [2, 17, 0, 0, 0, 0, 0, 0]
                .into_iter()
                .zip([-1, 62, -1, -1, -1, -1, -1, -1])
                .enumerate()
            {
                put_i32(&mut bytes, start + 0x48 + 4 * slot, vis);
                put_i32(&mut bytes, start + 0x68 + 4 * slot, warp);
            }
            put_i32(&mut bytes, start + 0x90, 1);
        }
    }
    bytes
}

fn level_presets(level_files: i32, map_files: i32) -> Vec<u8> {
    let mut bytes = records(0x1b0, 4);
    for (ordinal, def, level, files) in [
        (0, 0, 8, 1),
        (1, 3, 1, level_files),
        (2, 2, 1, 4),
        (3, 3, 0, map_files),
    ] {
        let start = 4 + ordinal * 0x1b0;
        put_i32(&mut bytes, start, def);
        put_i32(&mut bytes, start + 4, level);
        put_i32(&mut bytes, start + 0x40, files);
        // Keep LvlPrest map size distinct from LevelDefs placement size.
        put_i32(&mut bytes, start + 0x28, 12);
        put_i32(&mut bytes, start + 0x2c, 16);
        if ordinal == 3 {
            put_i32(&mut bytes, start + 0x1ac, DT1_MASK as i32);
        }
        let write_slot = |bytes: &mut [u8], slot: usize, name: &[u8]| {
            let at = start + 0x44 + slot * 0x3c;
            bytes[at..at + name.len()].copy_from_slice(name);
        };
        for slot in 0..6 {
            let name = match (ordinal, slot) {
                (3, 1) => b"generated/plan-west.ds1".as_slice(),
                (3, 2) => b"generated/plan-north.ds1".as_slice(),
                _ => b"generated/plan-decoy.ds1".as_slice(),
            };
            write_slot(&mut bytes, slot, name);
        }
    }
    bytes
}

fn authored_ds1(stored_size: [i32; 2], floor: i32) -> Vec<u8> {
    let [width, height] = stored_size;
    let cells = (width * height) as usize;
    // v7, minus-one dimensions, no dependencies or walls, then one floor,
    // a shadow plane and a zero object count.
    let mut floors = vec![0; cells];
    floors[0] = floor;
    [7_i32, width - 1, height - 1, 0, 0]
        .into_iter()
        .chain(floors)
        .chain(vec![0; cells])
        .chain([0])
        .flat_map(i32::to_le_bytes)
        .collect()
}

#[derive(Clone, Copy)]
enum WestMember {
    Valid,
    MalformedPatch,
    Missing,
    Padded,
}

fn authored_archives(
    definitions: &[u8],
    presets: &[u8],
    west: WestMember,
) -> (tempfile::TempDir, DataSource) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut types = records(0x788, 2);
    for (slot, path) in [
        (1, b"generated/plan-first.dt1".as_slice()),
        (5, b"generated/plan-fifth.dt1".as_slice()),
    ] {
        let start = 4 + 0x788 + slot * 0x3c;
        types[start..start + path.len()].copy_from_slice(path);
    }
    let base_definitions = level_definitions([920, 1400]);
    let base_presets = level_presets(1, 1);
    let base_west = authored_ds1([1, 1], 0x0030_0002);
    let base_north = authored_ds1([1, 2], 0x0040_0002);
    let expansion_west = authored_ds1([2, 2], 0x0050_0002);
    let expansion_north = authored_ds1([2, 4], 0x0090_0002);
    let patch_west = authored_ds1([3, 2], 0x0070_0002);
    let padded_west = authored_ds1([13, 17], 0x00D0_0002);
    let decoy = authored_ds1([4, 1], 0x00B0_0002);
    let mut base_members = vec![
        (LEVEL_DEFS, base_definitions.as_slice()),
        (LEVEL_PRESETS_MEMBER, base_presets.as_slice()),
        (LEVEL_TYPES_MEMBER, types.as_slice()),
        (SLOT_TWO, base_north.as_slice()),
        (WRONG_FILE, decoy.as_slice()),
    ];
    let mut expansion_members = vec![
        (LEVEL_PRESETS_MEMBER, presets),
        (SLOT_TWO, expansion_north.as_slice()),
    ];
    if !matches!(west, WestMember::Missing) {
        base_members.push((SLOT_ONE, base_west.as_slice()));
        expansion_members.push((SLOT_ONE, expansion_west.as_slice()));
    }
    let mut patch_members = vec![(LEVEL_DEFS, definitions)];
    match west {
        WestMember::Valid => patch_members.push((SLOT_ONE, patch_west.as_slice())),
        WestMember::MalformedPatch => patch_members.push((SLOT_ONE, b"bad")),
        WestMember::Missing => {}
        WestMember::Padded => patch_members.push((SLOT_ONE, padded_west.as_slice())),
    }
    write_archive(root.join("d2data.mpq"), &base_members);
    write_archive(root.join("d2exp.mpq"), &expansion_members);
    write_archive(root.join("Patch_D2.mpq"), &patch_members);
    let archives = DataSource::open_legacy(root, true).unwrap();
    (directory, archives)
}

#[test]
fn act1_town_keeps_game_act_and_level_seed_provenance() {
    // Expected values use successive draws from the two-word seed.
    let (_directory, mut archives) = authored_archives(
        &level_definitions(ANCHOR),
        &level_presets(6, 5),
        WestMember::Valid,
    );
    for (forced, object, game_high, act_start, level_low, map_low, map_high) in [
        (
            FIRST_SEED,
            0x0275_CB48,
            0x5194_EDE9,
            0xC398_ABFF,
            0xC398_AC00,
            0x6D3C_5E9A,
            0x5194_EDE9,
        ),
        (
            SECOND_SEED,
            0xE76A_1D80,
            0x1DFA_5187,
            0x47DF_90D6,
            0x47DF_90D7,
            0x1CCD_680D,
            0x1DFA_5188,
        ),
    ] {
        let seeds = GameSeeds::from_forced(forced);
        assert_eq!(seeds.wire_game_seed, forced);
        assert_eq!(seeds.wire_object_seed, object);
        assert_eq!(seeds.game_rng, Seed::from_words(object, game_high));
        let plan = load(&mut archives, true, seeds.wire_game_seed, 0).unwrap();
        assert_eq!(plan.drlg_start_seed, act_start);
        assert_eq!(plan.level_reset_seed, Seed::from_words(level_low, 666));
        assert_eq!(plan.post_map_seed, Seed::from_words(map_low, map_high));
        assert_eq!(seeds.game_rng, Seed::from_words(object, game_high));
    }

    // An independently resolved wire word can differ from the input to the
    // running game stream. Startup draws advance only the latter.
    let split = GameSeeds::after_roll_seed(SECOND_SEED, Seed::from_words(FIRST_SEED, 666));
    assert_eq!(split.wire_game_seed, SECOND_SEED);
    assert_eq!(split.wire_object_seed, 0x0275_CB48);
    assert_eq!(split.game_rng, Seed::from_words(0x0275_CB48, 0x5194_EDE9));
    let plan = load(&mut archives, true, split.wire_game_seed, 0).unwrap();
    assert_eq!(plan.drlg_start_seed, 0x47DF_90D6);

    let seeds = GameSeeds::from_forced(1);
    assert_eq!(seeds.wire_game_seed, 1);
    assert_eq!(seeds.wire_object_seed, 0x2F2E_D81B);
    assert_eq!(seeds.game_rng, Seed::from_words(0x2F2E_D81B, 0x2C89_0AFD));
}

#[test]
fn act1_town_commits_placement_direction_to_the_winning_physical_member() {
    let (_directory, mut archives) = authored_archives(
        &level_definitions(ANCHOR),
        &level_presets(6, 5),
        WestMember::Valid,
    );
    let provenance = load(&mut archives, true, FIRST_SEED, 0).unwrap();
    let level = &provenance.level_definition;
    assert_eq!(
        (level.source.archive.as_str(), level.source.record_count),
        ("Patch_D2.mpq", 18)
    );
    assert_eq!(level.depend, 4);
    assert_eq!(level.vis, [2, 17, 0, 0, 0, 0, 0, 0]);
    assert_eq!(level.warp, [-1, 62, -1, -1, -1, -1, -1, -1]);
    assert!(level.position);

    let preset = &provenance.preset_definition;
    assert_eq!(
        (preset.source.archive.as_str(), preset.source.record_count),
        ("d2exp.mpq", 4)
    );
    assert_eq!((preset.files, preset.dt1_mask), (5, DT1_MASK));
    let types = &provenance.level_types;
    assert_eq!(
        (types.archive.as_str(), types.record_count),
        ("d2data.mpq", 2)
    );

    assert_eq!(provenance.dt1.len(), 5);
    for (declaration, (slot, name)) in provenance.dt1.iter().zip([(1, TILE_ONE), (5, TILE_FIVE)]) {
        assert_eq!(declaration.name, name);
        match &declaration.source {
            DeclarationSource::TableSlot {
                table,
                archive,
                ordinal,
                slot: declared_slot,
            } => {
                assert_eq!(
                    (*table, archive.as_str(), *ordinal, *declared_slot),
                    (LEVEL_TYPES_MEMBER, "d2data.mpq", 1, slot)
                );
            }
            source => panic!("expected physical LvlTypes slot, got {source:?}"),
        }
    }
    assert!(
        provenance.dt1[2..]
            .iter()
            .all(|declaration| matches!(&declaration.source, DeclarationSource::CommonTileLibrary))
    );

    let sizes = [[40, 32], [48, 40], [56, 48]];
    for (seed, origins, preliminary, candidate, slot, name, archive, bounds, floor, bytes) in [
        (
            FIRST_SEED,
            [[168, 784], [160, 784], [152, 800]],
            0,
            2,
            1,
            SLOT_ONE,
            "Patch_D2.mpq",
            [0..3, 0..2],
            0x0070_0002,
            72,
        ),
        (
            SECOND_SEED,
            [[440, 704], [440, 712], [416, 712]],
            5,
            0,
            2,
            SLOT_TWO,
            "d2exp.mpq",
            [0..2, 0..4],
            0x0090_0002,
            88,
        ),
    ] {
        for (difficulty, (origin, size)) in origins.into_iter().zip(sizes).enumerate() {
            let plan = load(&mut archives, true, seed, difficulty as u8).unwrap();
            assert_eq!(plan.preset.ordinals(), (3, 1));
            assert_eq!(plan.origin, origin);
            assert_eq!(plan.size, size);
            assert_eq!(plan.map_size, [12, 16]);
            assert_eq!(plan.preliminary_file_slot, Some(preliminary));
            assert_eq!(plan.map_file_candidate, candidate);
            assert_eq!(plan.file_slot, slot);
            assert_eq!(plan.member.name, name);
            assert_eq!(plan.member.archive, archive);
            assert_eq!(plan.member.decoded_bytes, bytes);
            match &plan.member.source {
                DeclarationSource::TableSlot {
                    table,
                    archive,
                    ordinal,
                    slot: declared_slot,
                } => {
                    assert_eq!(
                        (*table, archive.as_str(), *ordinal, *declared_slot),
                        (LEVEL_PRESETS_MEMBER, "d2exp.mpq", 3, slot)
                    );
                }
                source => panic!("expected physical LvlPrest slot, got {source:?}"),
            }
            assert_eq!(plan.grid.bounds(), bounds);
            assert_eq!(plan.grid.cell(Ds1Plane::Floor(0), 0, 0), Ok(floor));
        }
    }
}

#[test]
fn act1_town_uses_stony_field_offset_and_preserves_zero_file_draw_guards() {
    let shifted = level_definitions([416, 640]);
    for (level_files, map_files, preliminary, post_map) in [
        (6, 0, Some(0), Seed::from_words(0xC398_AC00, 666)),
        (0, 0, None, Seed::from_words(0xC398_AC00, 666)),
        (1, 1, Some(0), Seed::from_words(0x6D3C_5E9A, 0x5194_EDE9)),
    ] {
        let (_directory, mut archives) = authored_archives(
            &shifted,
            &level_presets(level_files, map_files),
            WestMember::Valid,
        );
        let plan = load(&mut archives, true, FIRST_SEED, 0).unwrap();
        assert_eq!(plan.origin, [264, 720]);
        assert_eq!(plan.size, [40, 32]);
        assert_eq!(plan.preliminary_file_slot, preliminary);
        assert_eq!(plan.map_file_candidate, 0);
        assert_eq!(plan.post_map_seed, post_map);
        assert_eq!(plan.file_slot, 1);
        assert_eq!(plan.member.name, SLOT_ONE);
    }

    let mut fallback = level_presets(6, 5);
    put_i32(&mut fallback, 4 + 3 * 0x1b0 + 0x2c, 0);
    let (_directory, mut archives) = authored_archives(&shifted, &fallback, WestMember::Valid);
    let plan = load(&mut archives, true, FIRST_SEED, 1).unwrap();
    assert_eq!(plan.origin, [256, 720]);
    assert_eq!(plan.size, [48, 40]);
    assert_eq!(plan.map_size, [48, 40]);

    let mut scan = level_presets(6, 5);
    put_i32(&mut scan, 4 + 3 * 0x1b0 + 0x34, 1);
    let (_directory, mut archives) = authored_archives(&shifted, &scan, WestMember::Padded);
    let plan = load(&mut archives, true, FIRST_SEED, 0).unwrap();
    assert!(plan.preset_definition.scan);
    assert_eq!(plan.map_size, [12, 16]);
    assert_eq!(plan.grid.bounds(), [0..13, 0..17]);
    assert_eq!(plan.grid.cell(Ds1Plane::Floor(0), 0, 0), Ok(0x00D0_0002));
}

fn assert_refusal(
    definitions: &[u8],
    presets: &[u8],
    west: WestMember,
    difficulty: u8,
    kind: ErrorKind,
    fragments: &[&str],
) {
    let (_directory, mut archives) = authored_archives(definitions, presets, west);
    let error = load(&mut archives, true, FIRST_SEED, difficulty).unwrap_err();
    assert_eq!(error.kind(), kind, "{error}");
    let message = error.to_string();
    for fragment in fragments {
        assert!(message.contains(fragment), "{message:?} lacks {fragment:?}");
    }
}

#[test]
fn act1_town_rejects_bad_tables_and_missing_or_malformed_winners() {
    let definitions = level_definitions(ANCHOR);
    let presets = level_presets(6, 5);
    for (west, kind, fragment) in [
        (
            WestMember::MalformedPatch,
            ErrorKind::InvalidData,
            "truncated DS1 header",
        ),
        (
            WestMember::Missing,
            ErrorKind::NotFound,
            "missing archive member",
        ),
    ] {
        // Slot two remains readable, and the malformed patch case has two valid
        // lower-priority copies of slot one.
        assert_refusal(&definitions, &presets, west, 0, kind, &[SLOT_ONE, fragment]);
    }

    let mut short = definitions.clone();
    short.pop();
    assert_refusal(
        &short,
        &presets,
        WestMember::Valid,
        0,
        ErrorKind::InvalidData,
        &["leveldefs.bin", "record count"],
    );

    let mut no_burial = definitions.clone();
    put_i32(&mut no_burial, 0, 17);
    no_burial.truncate(4 + 17 * 0x9c);
    assert_refusal(
        &no_burial,
        &presets,
        WestMember::Valid,
        0,
        ErrorKind::InvalidData,
        &["17"],
    );

    let mut bad_def = presets.clone();
    put_i32(&mut bad_def, 4 + 0x1b0, 4);
    assert_refusal(
        &definitions,
        &bad_def,
        WestMember::Valid,
        0,
        ErrorKind::InvalidData,
        &["lvlprest.bin", "Def 4"],
    );

    for (level_files, map_files) in [(7, 5), (6, 7)] {
        assert_refusal(
            &definitions,
            &level_presets(level_files, map_files),
            WestMember::Valid,
            0,
            ErrorKind::InvalidData,
            &["lvlprest.bin", "Files 7"],
        );
    }

    assert_refusal(
        &definitions,
        &presets,
        WestMember::Valid,
        3,
        ErrorKind::InvalidData,
        &["difficulty"],
    );

    let mut scan = presets.clone();
    put_i32(&mut scan, 4 + 3 * 0x1b0 + 0x34, 1);
    assert_refusal(
        &definitions,
        &scan,
        WestMember::Valid,
        0,
        ErrorKind::InvalidData,
        &[SLOT_ONE, "dimensions", "padding"],
    );

    let overflowing_anchor = level_definitions([ANCHOR[0], i32::MAX - 16]);
    assert_refusal(
        &overflowing_anchor,
        &presets,
        WestMember::Valid,
        0,
        ErrorKind::InvalidData,
        &["rectangle", "level 4"],
    );
}

#[path = "act1_town_room_tests.rs"]
mod act1_town_room_tests;

#[test]
fn act1_town_direction_two_uses_parent_world_y() {
    let (_directory, mut archives) = authored_archives(
        &level_definitions(ANCHOR),
        &level_presets(6, 5),
        WestMember::Valid,
    );

    // The Moor uses direction 2.
    let moor_direction = load(&mut archives, true, 3, 0).unwrap();
    assert_eq!(moor_direction.origin, [184, 680]);

    // Direction 2 reaches both flip branches during the placement search.
    let path_directions = load(&mut archives, true, 4, 0).unwrap();
    assert_eq!(path_directions.origin, [384, 624]);
    assert_eq!(path_directions.file_slot, 1);
    assert_eq!(path_directions.member.name, SLOT_ONE);
}
