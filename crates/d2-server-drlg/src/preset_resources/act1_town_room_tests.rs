use std::io;

use super::{
    ANCHOR, FIRST_SEED, LEVEL_DEFS, SLOT_ONE, level_definitions, level_presets, put_i32, records,
};
use crate::{
    preset_resources::{
        LEVEL_PRESETS_MEMBER, LEVEL_TYPES_MEMBER, DataSource,
        act1_town::{
            load,
            rooms::{
                PopRegion,
                PresetUnitKind::{self, Monster, Object},
                TownRooms,
            },
        },
        fixtures::write_archive,
    },
    seed::Seed,
};

const OBJECTS: &str = r"data\global\excel\objects.bin";
const MON_PRESET: &str = r"data\global\excel\monpreset.bin";
const MON_STATS: &str = r"data\global\excel\monstats.bin";
const SUPER_UNIQUES: &str = r"data\global\excel\superuniques.bin";
const ORIGIN: [i32; 2] = [168, 784];
const MAP_SIZE: [i32; 2] = [11, 10];

#[derive(Clone, Copy)]
struct Gates {
    scan: bool,
    pops: i32,
    outdoors: bool,
    populate: bool,
    linked_slot: Option<usize>,
}

const SCAN: Gates = Gates {
    scan: true,
    pops: 0,
    outdoors: true,
    populate: false,
    linked_slot: Some(2),
};

const OFF: Gates = Gates {
    scan: false,
    pops: 0,
    outdoors: false,
    populate: true,
    linked_slot: None,
};

fn generated_ds1(units: &[[i32; 5]]) -> Vec<u8> {
    let [width, height] = MAP_SIZE;
    let stride = (width + 1) as usize;
    let cells = stride * (height + 1) as usize;
    let mut walls = [
        vec![0_i32; cells],
        vec![0; cells],
        vec![0; cells],
        vec![0; cells],
    ];
    // Author markers in a shuffled order so the result must follow the DS1 scan order.
    for (layer, x, y, orientation, style, sub, special) in [
        (1, 0, 0, 11, 33, 0, false),
        (0, 1, 5, 11, 31, 2, false),
        (0, 9, 1, 10, 30, 3, false),
        (0, 10, 1, 10, 8, 4, false),
        (1, 2, 9, 11, 8, 7, false),
        (0, 1, 1, 10, 32, 9, false),
        (0, 3, 7, 9, 33, 0, false),
        (0, 11, 2, 10, 30, 4, false),
        (1, 5, 10, 11, 31, 0, false),
        (0, 2, 2, 10, 1, 0, false),
        (0, 9, 2, 11, 3, 4, false),
        (1, 2, 8, 10, 4, 7, true),
        (1, 9, 9, 10, 7, 2, false),
        (1, 11, 9, 10, 5, 0, false),
    ] {
        let i = y * stride + x;
        let sign_bit = if special { i32::MIN } else { 0 };
        walls[layer * 2][i] = sign_bit | (style << 20) | (sub << 8);
        walls[layer * 2 + 1][i] = orientation;
    }
    // DS1 v7 uses stored-minus-one dimensions and interleaved wall/orientation planes.
    [7_i32, width, height, 0, 2]
        .into_iter()
        .chain(walls.into_iter().flatten())
        .chain(vec![0; cells * 2])
        .chain([units.len() as i32])
        .chain(units.iter().flatten().copied())
        .flat_map(i32::to_le_bytes)
        .collect()
}

fn generated_objects(count: i32, flagged: &[usize]) -> Vec<u8> {
    let mut table = records(0x1c0, count);
    for &class_id in flagged {
        table[4 + class_id * 0x1c0 + 0x167] = 0x40;
    }
    table
}

fn mon_preset() -> Vec<u8> {
    let rows = [
        (1, 1, 0xCC_u16),
        (1, 1, 0x173),
        (1, 2, 1),
        (1, 0, 0x21),
        (1, 0, 0x22),
        (1, 0, 0x23),
        (2, 1, 0xCC),
    ];
    let mut table = 7_i32.to_le_bytes().to_vec();
    for (act, kind, place) in rows {
        table.extend([act, kind]);
        table.extend(place.to_le_bytes());
    }
    table
}

fn build(gates: Gates, units: &[[i32; 5]], tables: &[(&str, &[u8])]) -> io::Result<TownRooms> {
    let mut definitions = level_definitions(ANCHOR);
    let town = 4 + 0x9c;
    for slot in 0..8 {
        put_i32(&mut definitions, town + 0x48 + 4 * slot, 0);
        put_i32(&mut definitions, town + 0x68 + 4 * slot, -1);
    }
    if let Some(slot) = gates.linked_slot {
        put_i32(&mut definitions, town + 0x48 + 4 * slot, 2);
        // Outdoor placement overwrites this linked slot with warp -1.
        put_i32(&mut definitions, town + 0x68 + 4 * slot, 62);
    }

    let mut presets = level_presets(6, 5);
    let def = 4 + 3 * 0x1b0;
    for (offset, value) in [
        (0x08, i32::from(gates.populate)),
        (0x10, i32::from(gates.outdoors)),
        (0x28, MAP_SIZE[0]),
        (0x2c, MAP_SIZE[1]),
        (0x34, i32::from(gates.scan)),
        (0x38, gates.pops),
        (0x1ac, 0),
    ] {
        put_i32(&mut presets, def + offset, value);
    }
    let types = records(0x788, 2);
    let ds1 = generated_ds1(units);
    let mut members = vec![
        (LEVEL_DEFS, definitions.as_slice()),
        (LEVEL_PRESETS_MEMBER, presets.as_slice()),
        (LEVEL_TYPES_MEMBER, types.as_slice()),
        (SLOT_ONE, ds1.as_slice()),
    ];
    members.extend_from_slice(tables);

    let directory = tempfile::tempdir().unwrap();
    write_archive(directory.path().join("d2data.mpq"), &members);
    let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
    let plan = load(&mut archives, false, FIRST_SEED, 0).unwrap();
    assert_eq!(plan.origin, ORIGIN);
    assert_eq!(plan.map_size, MAP_SIZE);
    assert_eq!(
        plan.post_map_seed,
        Seed::from_words(0x6D3C_5E9A, 0x5194_EDE9)
    );
    plan.build_rooms(&mut archives)
}

fn assert_spawns(layout: &TownRooms) {
    let observed: Vec<_> = layout
        .spawn_points
        .iter()
        .map(|point| (point.tile, point.spawn_type))
        .collect();
    assert_eq!(
        observed,
        [
            ([169, 785], 10),
            ([177, 785], 3),
            ([169, 789], 7),
            ([168, 784], 11)
        ]
    );
}

fn assert_unadvanced_scan_rooms(layout: &TownRooms, flags: [u32; 4]) {
    assert_eq!(
        layout.post_scan_seed,
        Seed::from_words(0x6D3C_5E9A, 0x5194_EDE9)
    );
    assert_eq!(
        layout.post_room_seed,
        Seed::from_words(0xEEFA_C867, 0x2BCC_87C6)
    );
    assert_room_sequence(
        layout,
        flags,
        [
            (0x9D60_29DD, 0x63AD_3416),
            (0xA00B_B6B7, 0x2BCC_87C6),
            (0x4C14_93FC, 0x4EEF_144A),
            (0x8FAF_C6F1, 0x1CEE_0A17),
        ],
    );
}

fn assert_room_sequence(layout: &TownRooms, flags: [u32; 4], room_pairs: [(u32, u32); 4]) {
    let expected = [
        ([176, 792], [3, 2]),
        ([168, 792], [8, 2]),
        ([176, 784], [3, 8]),
        ([168, 784], [8, 8]),
    ];
    assert_eq!(layout.rooms.len(), expected.len());
    for (((room, (origin, size)), flags), (low, high)) in
        layout.rooms.iter().zip(expected).zip(flags).zip(room_pairs)
    {
        assert_eq!((room.origin, room.size, room.flags), (origin, size, flags));
        assert_eq!((room.preset_def, room.dt1_mask), (3, 0));
        assert_eq!(room.initial_seed, low);
        assert_eq!(room.seed, Seed::from_words(low, high));
    }
}

#[test]
fn empty_scan_keeps_stream_and_orders_spawn_markers_and_partial_rooms() {
    let layout = build(SCAN, &[], &[]).unwrap();
    assert_eq!(layout.town.origin, ORIGIN);
    assert_eq!(layout.town.level_definition.warp[2], 62);
    assert_eq!(layout.vis, [0, 0, 2, 0, 0, 0, 0, 0]);
    assert_eq!(layout.warp, [-1; 8]);
    assert!(layout.pop_regions.is_empty());
    assert!(layout.preset_units.as_ref().unwrap().is_empty());
    assert_spawns(&layout);
    assert_unadvanced_scan_rooms(
        &layout,
        [0x0088_0040, 0x0088_0140, 0x0088_00C0, 0x0088_0060],
    );
}

#[test]
fn scan_and_pops_gate_direct_objects_and_subclass_stamps() {
    let units = [[2, 0, 2, 3, 0x1200], [2, 163, 42, 44, 0x20]];
    let objects = generated_objects(14, &[12]);
    let expected = [
        (0, Object, 12, [842, 3923], 0x1200),
        (1, Object, 13, [882, 3964], 0x20),
    ];

    let layout = build(SCAN, &units, &[(OBJECTS, &objects)]).unwrap();
    assert_spawns(&layout);
    assert_unadvanced_scan_rooms(
        &layout,
        [0x0088_0040, 0x0088_0140, 0x0088_00C0, 0x008B_0060],
    );
    assert_units(&layout, &expected);

    let pops = build(Gates { pops: 1, ..OFF }, &units, &[]).unwrap();
    assert!(pops.spawn_points.is_empty());
    assert_eq!(pops.vis, [2, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(pops.warp, [-1; 8]);
    assert_eq!(
        pops.pop_regions,
        [PopRegion {
            group: 1,
            sub_index: 4,
            origin: [170, 785],
            size: [9, 9]
        }]
    );
    assert_unadvanced_scan_rooms(&pops, [0x10; 4]);
    assert_units(&pops, &expected);

    let off = build(OFF, &units, &[]).unwrap();
    assert!(off.spawn_points.is_empty());
    assert!(off.pop_regions.is_empty());
    assert!(off.preset_units.is_none());
    assert_unadvanced_scan_rooms(&off, [0x10; 4]);
}

#[test]
fn scans_draw_in_reverse_file_order_and_returns_accepted_units_in_file_order() {
    let units = [
        [1, 5, 2, 3, 0x500],
        [2, 731, 5, 5, 0x501],
        [1, 5, 8, 7, 0x502],
        [1, 4, 11, 9, 0x503],
        [1, 1, 14, 11, 0x504],
        [1, 3, 17, 13, 0x505],
        [1, 0, 20, 15, 0x506],
        [1, 2, 23, 17, 0x507],
        [1, 6, 26, 19, 0x508],
        [2, 411, 29, 21, 0x509],
        [2, 346, 42, 44, 0x50A],
    ];
    let objects = generated_objects(262, &[196]);
    let monpreset = mon_preset();
    let monstats = records(0x1a8, 400);
    let superuniques = records(0x34, 7);
    let layout = build(
        SCAN,
        &units,
        &[
            (OBJECTS, &objects),
            (MON_PRESET, &monpreset),
            (MON_STATS, &monstats),
            (SUPER_UNIQUES, &superuniques),
        ],
    )
    .unwrap();
    assert_units(
        &layout,
        &[
            (1, Object, 581, [845, 3925], 0x501),
            (2, Monster, 442, [848, 3927], 0x502),
            (3, Monster, 441, [851, 3929], 0x503),
            (4, Monster, 371, [854, 3931], 0x504),
            (5, Monster, 440, [857, 3933], 0x505),
            (7, Monster, 401, [863, 3937], 0x507),
            (8, Monster, 6, [866, 3939], 0x508),
            (9, Object, 261, [869, 3941], 0x509),
        ],
    );
    assert_spawns(&layout);
    assert_eq!(
        layout.post_scan_seed,
        Seed::from_words(0xBB9A_5EA3, 0x4295_B695)
    );
    assert_eq!(
        layout.post_room_seed,
        Seed::from_words(0xE7FD_DE9A, 0x1747_56C3)
    );
    // The omitted object at index 10 still contributes its subclass flag to
    // the bottom-right grid cell, which is first in the prepended room list.
    assert_room_sequence(
        &layout,
        [0x008B_0040, 0x0088_0140, 0x0088_00C0, 0x0088_0060],
        [
            (0x42AE_EF1C, 0x60C3_0FB7),
            (0x8F21_8683, 0x1747_56C3),
            (0x2818_755A, 0x58DC_5AB1),
            (0x86CC_E7AE, 0x0FB7_5E15),
        ],
    );
}

fn assert_units(layout: &TownRooms, expected: &[(usize, PresetUnitKind, i32, [i32; 2], u32)]) {
    let units = layout.preset_units.as_ref().unwrap();
    assert_eq!(units.len(), expected.len());
    for (unit, &(source_index, kind, class_id, position, flags)) in units.iter().zip(expected) {
        assert_eq!(unit.source_index, source_index);
        assert_eq!(unit.kind, kind);
        assert_eq!(unit.mode, i32::from(kind == Monster));
        assert_eq!(unit.class_id, class_id);
        assert_eq!(unit.position, position);
        assert_eq!(unit.flags as u32, flags);
    }
}

#[test]
fn scan_refuses_bad_tables_and_unsupported_units() {
    let unsupported = [[4, 0, 2, 3, 0]];
    let error = build(SCAN, &unsupported, &[]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains("record 0"), "{error}");
    assert!(error.to_string().contains("type 4"), "{error}");

    let object = [[2, 0, 2, 3, 0]];
    let error = build(SCAN, &object, &[]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(error.to_string().contains("objects.bin"), "{error}");

    let mut malformed = generated_objects(13, &[]);
    malformed.pop();
    let error = build(SCAN, &object, &[(OBJECTS, &malformed)]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("objects.bin"), "{error}");

    // Class 196 rolls odd and is omitted. The later room-flag scan still
    // requires physical object row 196, which is absent here.
    let omitted = [[2, 346, 42, 44, 0]];
    let objects = generated_objects(196, &[]);
    let error = build(SCAN, &omitted, &[(OBJECTS, &objects)]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("196"), "{error}");

    let monster = [[1, 0, 2, 3, 0]];
    let mut malformed = mon_preset();
    malformed.pop();
    let monstats = records(0x1a8, 400);
    let superuniques = records(0x34, 7);
    let error = build(
        SCAN,
        &monster,
        &[
            (MON_PRESET, &malformed),
            (MON_STATS, &monstats),
            (SUPER_UNIQUES, &superuniques),
        ],
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("monpreset.bin"), "{error}");
}

#[path = "act1_town_entry_tests.rs"]
mod act1_town_entry_tests;

#[test]
fn caps_superunique_count_before_preset_class_and_scan_draws() {
    // The loader caps 513 physical superunique rows at 512. With 400 normal
    // rows, extra 0x21 therefore resolves to live class 945.
    let mut monpreset = records(4, 1);
    monpreset[4..].copy_from_slice(&[1, 0, 0x21, 0]);
    let monstats = records(0x1a8, 400);
    let superuniques = records(0x34, 513);
    let layout = build(
        SCAN,
        &[[1, 0, 2, 3, 0x510], [1, 945, 5, 5, 0x511]],
        &[
            (MON_PRESET, &monpreset),
            (MON_STATS, &monstats),
            (SUPER_UNIQUES, &superuniques),
        ],
    )
    .unwrap();

    // Direct class and preset alias both draw in reverse file order. The
    // low bits are 3 and 2, so the accepted records return in file order.
    assert_units(
        &layout,
        &[
            (0, Monster, 945, [842, 3923], 0x510),
            (1, Monster, 945, [845, 3925], 0x511),
        ],
    );
    assert_eq!(
        layout.post_scan_seed,
        Seed::from_words(0xBD3F_7DFA, 0x1CEE_0A17)
    );
    assert_eq!(
        layout.post_room_seed,
        Seed::from_words(0x707A_F603, 0x53E8_8ACD)
    );
}
