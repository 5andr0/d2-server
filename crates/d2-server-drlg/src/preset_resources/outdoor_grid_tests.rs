use std::io::ErrorKind;

use super::outdoor_grid::{
    OutdoorCell, OutdoorGrid, OutdoorPreset, OutdoorRoomKind, OutdoorRoomPlan, OutdoorSubstitution,
    PresetScan, plan,
};
use crate::seed::Seed;

const LEVEL: i32 = 42;
const OUTDOOR_DT1: u32 = 0x0102_0304;
const SEED: [u32; 2] = [0x4831_90EF, 0xC405_7081];

fn word_pair([low, high]: [u32; 2]) -> Seed {
    Seed::from_words(low, high)
}

fn cell(link: u32, outdoor: u32, misc: u32) -> OutdoorCell<'static> {
    OutdoorCell {
        link_flags: link,
        outdoor_flags: outdoor,
        misc_flags: misc,
        preset: None,
    }
}

struct ExpectedRoom {
    allocation_index: usize,
    source_cell: [usize; 2],
    origin: [i32; 2],
    size: [i32; 2],
    flags: u32,
    dt1_mask: u32,
    initial_seed: u32,
    seed: [u32; 2],
    kind: OutdoorRoomKind,
}

fn assert_rooms(plan: &OutdoorRoomPlan, expected: &[ExpectedRoom]) {
    assert_eq!(plan.rooms.len(), expected.len());
    for (room, expected) in plan.rooms.iter().zip(expected) {
        assert_eq!(room.level_id, LEVEL);
        assert_eq!(room.allocation_index, expected.allocation_index);
        assert_eq!(room.source_cell, expected.source_cell);
        assert_eq!(room.origin, expected.origin);
        assert_eq!(room.size, expected.size);
        assert_eq!(room.flags, expected.flags);
        assert_eq!(room.dt1_mask, expected.dt1_mask);
        assert_eq!(room.initial_seed, expected.initial_seed);
        assert_eq!(room.seed, word_pair(expected.seed));
        assert_eq!(room.kind, expected.kind);
    }
}

#[test]
fn outdoor_grid_preserves_priority_clipped_chunks_flags_and_native_allocation_order() {
    let mut cells: [OutdoorCell<'_>; 12] = std::array::from_fn(|_| cell(0, 0x0100, 0));
    cells[0] = cell(0x4000_0002, 0x8120_0401, 0x8765_4321);
    // A prepared preset wins over the ordinary-room suppression flag. The
    // authoritative file nibble is 4, while Files=5 produces preliminary 3.
    cells[1] = OutdoorCell {
        link_flags: 0x0042,
        outdoor_flags: 0xA034_0300,
        misc_flags: 0x1357_9BDF,
        preset: Some(OutdoorPreset {
            def: 55,
            files: 5,
            size: [13, 9],
            dt1_mask: 0x0028_0001,
            outdoors: false,
            populate: false,
            scan: PresetScan::Prepared {
                level_draws: 2,
                waypoint_chunks: &[[1, 0], [0, 1]],
                chunk_vis_flags: &[],
            },
        }),
    };
    // Marked preset without a Def is empty even with the ordinary skip clear.
    cells[2] = cell(0x1110, 0x0200, 0x1234);
    cells[7] = OutdoorCell {
        link_flags: 0x0020,
        outdoor_flags: 0x0002_0200,
        misc_flags: 0,
        preset: Some(OutdoorPreset {
            def: 56,
            files: 0,
            size: [5, 7],
            dt1_mask: 0x0040_0002,
            outdoors: true,
            populate: true,
            scan: PresetScan::Lazy,
        }),
    };
    // An unmarked preset declaration cannot take over an ordinary grid cell.
    cells[8] = OutdoorCell {
        preset: Some(OutdoorPreset {
            def: 57,
            files: 6,
            size: [8, 8],
            dt1_mask: 0x1000,
            outdoors: false,
            populate: false,
            scan: PresetScan::Lazy,
        }),
        ..cell(0x0000_2031, 0xDEAD_0040, 0x4000_FF00)
    };
    let grid = OutdoorGrid {
        level_id: LEVEL,
        origin: [-40, 72],
        size: [35, 27], // Floor division supplies exactly four by three outer cells.
        level_flags: 0x0090,
        preset_open_vis_flags: 0x0090,
        outdoor_dt1_mask: OUTDOOR_DT1,
        substitutions: &[],
        cells: &cells,
    };
    let planned = plan(&grid, word_pair(SEED)).unwrap();
    assert_eq!(
        planned.post_room_seed,
        word_pair([0xA28C_C252, 0x2EE4_E66E])
    );
    assert_rooms(
        &planned,
        &[
            ExpectedRoom {
                allocation_index: 6,
                source_cell: [0, 2],
                origin: [-40, 88],
                size: [8, 8],
                flags: 0x000C_2031,
                dt1_mask: OUTDOOR_DT1,
                initial_seed: 0x830B_ABB4,
                seed: [0x830B_ABB4, 0x43CC_5D40],
                kind: OutdoorRoomKind::Outdoor {
                    outdoor_flags: 0xDEAD_0040,
                    misc_flags: 0x4000_FF00,
                    substitution_mask: 0,
                },
            },
            ExpectedRoom {
                allocation_index: 5,
                source_cell: [3, 1],
                origin: [-16, 80],
                size: [5, 7],
                flags: 0x000C_00B0,
                dt1_mask: 0x0040_0002,
                initial_seed: 0x433C_B36A,
                seed: [0x433C_B36A, 0x2EE4_E66E],
                kind: OutdoorRoomKind::Preset {
                    def: 56,
                    preliminary_slot: 0,
                    committed_slot: 2,
                    chunk: [0, 0],
                },
            },
            ExpectedRoom {
                allocation_index: 4,
                source_cell: [1, 0],
                origin: [-24, 80],
                size: [5, 1],
                flags: 0x0084_00D2,
                dt1_mask: 0x0028_0001,
                initial_seed: 0x4A2B_38D8,
                seed: [0x4A2B_38D8, 0x5F50_1182],
                kind: OutdoorRoomKind::Preset {
                    def: 55,
                    preliminary_slot: 3,
                    committed_slot: 4,
                    chunk: [1, 1],
                },
            },
            ExpectedRoom {
                allocation_index: 3,
                source_cell: [1, 0],
                origin: [-32, 80],
                size: [8, 1],
                flags: 0x0087_00D2,
                dt1_mask: 0x0028_0001,
                initial_seed: 0x8538_3920,
                seed: [0x8538_3920, 0x2643_2452],
                kind: OutdoorRoomKind::Preset {
                    def: 55,
                    preliminary_slot: 3,
                    committed_slot: 4,
                    chunk: [0, 1],
                },
            },
            ExpectedRoom {
                allocation_index: 2,
                source_cell: [1, 0],
                origin: [-24, 72],
                size: [5, 8],
                flags: 0x0087_00D2,
                dt1_mask: 0x0028_0001,
                initial_seed: 0x5797_2C70,
                seed: [0x5797_2C70, 0x5F4C_2EA0],
                kind: OutdoorRoomKind::Preset {
                    def: 55,
                    preliminary_slot: 3,
                    committed_slot: 4,
                    chunk: [1, 0],
                },
            },
            ExpectedRoom {
                allocation_index: 1,
                source_cell: [1, 0],
                origin: [-32, 72],
                size: [8, 8],
                flags: 0x0084_00D2,
                dt1_mask: 0x0028_0001,
                initial_seed: 0x8925_5980,
                seed: [0x8925_5980, 0x0425_2EF8],
                kind: OutdoorRoomKind::Preset {
                    def: 55,
                    preliminary_slot: 3,
                    committed_slot: 4,
                    chunk: [0, 0],
                },
            },
            ExpectedRoom {
                allocation_index: 0,
                source_cell: [0, 0],
                origin: [-40, 72],
                size: [8, 8],
                flags: 0x400C_0002,
                dt1_mask: OUTDOOR_DT1,
                initial_seed: 0x8AC7_1DB6,
                seed: [0x8AC7_1DB6, 0x1BC0_EBEA],
                kind: OutdoorRoomKind::Outdoor {
                    outdoor_flags: 0x8120_0401,
                    misc_flags: 0x8765_4321,
                    substitution_mask: 0,
                },
            },
        ],
    );
}

#[test]
fn outdoor_grid_substitution_rows_change_only_the_forked_room_stream() {
    let cells = [cell(0x0020, 0x0040, 0x1234), cell(0x0040, 0x0400, 0x5678)];
    let substitutions = [
        OutdoorSubstitution {
            probability: 100,
            dt1_mask: 0x0010_0000,
        },
        OutdoorSubstitution {
            probability: 69,
            dt1_mask: 0x0020_0000,
        },
        OutdoorSubstitution {
            probability: 60,
            dt1_mask: 0x0040_0000,
        },
        OutdoorSubstitution {
            probability: -4,
            dt1_mask: 0x0080_0000,
        },
        OutdoorSubstitution {
            probability: 0,
            dt1_mask: 0x0100_0000,
        },
        OutdoorSubstitution {
            probability: 20,
            dt1_mask: 0x0200_0000,
        },
    ];
    let mut grid = OutdoorGrid {
        level_id: LEVEL,
        origin: [32, -20],
        size: [19, 10],
        level_flags: 0,
        preset_open_vis_flags: 0x0080,
        outdoor_dt1_mask: 0x8000_0040,
        substitutions: &substitutions,
        cells: &cells,
    };
    let planned = plan(&grid, word_pair(SEED)).unwrap();
    // In allocation order the percentiles are [92, 69, 51, 55, 94, 34]
    // and [93, 77, 72, 82, 46, 3]. Comparison is strict and rows always draw.
    assert_rooms(
        &planned,
        &[
            ExpectedRoom {
                allocation_index: 1,
                source_cell: [1, 0],
                origin: [40, -20],
                size: [8, 8],
                flags: 0x0008_0040,
                dt1_mask: 0x8210_0040,
                initial_seed: 0x33C9_6AC7,
                seed: [0xE151_99DB, 0x508A_0ACB],
                kind: OutdoorRoomKind::Outdoor {
                    outdoor_flags: 0x0400,
                    misc_flags: 0x5678,
                    substitution_mask: 0x21,
                },
            },
            ExpectedRoom {
                allocation_index: 0,
                source_cell: [0, 0],
                origin: [32, -20],
                size: [8, 8],
                flags: 0x0008_0020,
                dt1_mask: 0x8050_0040,
                initial_seed: 0x8AC7_1DB6,
                seed: [0x50BF_5382, 0x180E_228D],
                kind: OutdoorRoomKind::Outdoor {
                    outdoor_flags: 0x0040,
                    misc_flags: 0x1234,
                    substitution_mask: 0x05,
                },
            },
        ],
    );
    assert_eq!(
        planned.post_room_seed,
        word_pair([0xA8E3_A049, 0x1BC0_EBEA])
    );

    grid.substitutions = &[];
    let plain = plan(&grid, word_pair(SEED)).unwrap();
    assert_eq!(plain.post_room_seed, planned.post_room_seed);
    assert_eq!(plain.rooms[0].seed, word_pair([0x33C9_6AC7, 0x4671_3FEE]));
    assert_eq!(plain.rooms[1].seed, word_pair([0x8AC7_1DB6, 0x1BC0_EBEA]));
    for (plain, with_substitution) in plain.rooms.iter().zip(&planned.rooms) {
        assert_eq!(plain.initial_seed, with_substitution.initial_seed);
        assert_eq!(plain.dt1_mask, 0x8000_0040);
    }

    // A 32-bit shift masks its count, so selected row 32 shares bit zero.
    let mut wrapped = [OutdoorSubstitution {
        probability: 0,
        dt1_mask: 0,
    }; 33];
    wrapped[31] = OutdoorSubstitution {
        probability: 100,
        dt1_mask: 0x40,
    };
    wrapped[32] = OutdoorSubstitution {
        probability: 100,
        dt1_mask: 0x80,
    };
    grid.substitutions = &wrapped;
    let plan = plan(&grid, word_pair(SEED)).unwrap();
    assert_eq!(plan.post_room_seed, word_pair([0xA8E3_A049, 0x1BC0_EBEA]));
    for ((room, original), pair) in plan
        .rooms
        .iter()
        .zip(&plain.rooms)
        .zip([[0x42BC_5FB3, 0x481C_AC32], [0x2BDA_51D7, 0x5487_93C3]])
    {
        assert_eq!(room.initial_seed, original.initial_seed);
        assert_eq!(room.seed, word_pair(pair));
        assert_eq!(room.dt1_mask, 0x8000_00C0);
        assert!(matches!(
            room.kind,
            OutdoorRoomKind::Outdoor {
                substitution_mask: 0x8000_0001,
                ..
            }
        ));
    }
}

#[test]
fn outdoor_grid_single_file_draws_but_omitted_cells_leave_seed_intact() {
    let preset = OutdoorCell {
        preset: Some(OutdoorPreset {
            def: 33,
            files: 1,
            size: [4, 6],
            dt1_mask: 0x0010,
            outdoors: false,
            populate: true,
            scan: PresetScan::Lazy,
        }),
        ..cell(0x0040, 0x0200, 0)
    };
    let cells = [preset];
    let grid = OutdoorGrid {
        level_id: LEVEL,
        origin: [12, 380],
        size: [9, 15],
        level_flags: 0,
        preset_open_vis_flags: 0x0080,
        outdoor_dt1_mask: OUTDOOR_DT1,
        substitutions: &[],
        cells: &cells,
    };
    let planned = plan(&grid, word_pair(SEED)).unwrap();
    assert_eq!(
        planned.post_room_seed,
        word_pair([0xA8E3_A049, 0x1BC0_EBEA])
    );
    assert_rooms(
        &planned,
        &[ExpectedRoom {
            allocation_index: 0,
            source_cell: [0, 0],
            origin: [12, 380],
            size: [4, 6],
            flags: 0x00C0,
            dt1_mask: 0x0010,
            initial_seed: 0x33C9_6AC7,
            seed: [0x33C9_6AC7, 0x4671_3FEE],
            kind: OutdoorRoomKind::Preset {
                def: 33,
                preliminary_slot: 0,
                committed_slot: 0,
                chunk: [0, 0],
            },
        }],
    );

    // The outdoor caller supplies zero fallback dimensions. A preset with
    // either axis zero still draws for Files, then allocates no rooms.
    let mut empty_extent = preset;
    empty_extent.preset.as_mut().unwrap().size = [4, 0];
    let blank = plan(
        &OutdoorGrid {
            cells: &[empty_extent],
            ..grid
        },
        word_pair(SEED),
    )
    .unwrap();
    assert!(blank.rooms.is_empty());
    assert_eq!(blank.post_room_seed, word_pair([0x428A_686C, 0x1E1C_852D]));

    for flags in [0x0100, 0x0200, 0x0300] {
        let omitted = [cell(0x0040, flags, 0)];
        let skipped = plan(
            &OutdoorGrid {
                cells: &omitted,
                ..grid
            },
            word_pair(SEED),
        )
        .unwrap();
        assert!(skipped.rooms.is_empty());
        assert_eq!(skipped.post_room_seed, word_pair(SEED));
    }
}

#[test]
fn outdoor_grid_checks_outer_shape_padded_waypoints_and_physical_files() {
    let short = [cell(0, 0, 0)];
    let grid = OutdoorGrid {
        level_id: LEVEL,
        origin: [-40, 72],
        size: [19, 10],
        level_flags: 0,
        preset_open_vis_flags: 0,
        outdoor_dt1_mask: OUTDOOR_DT1,
        substitutions: &[],
        cells: &short,
    };
    let error = plan(&grid, word_pair(SEED)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("dimensions"), "{error}");

    let trial = |flags, preset: OutdoorPreset<'_>| {
        let cells = [
            OutdoorCell {
                preset: Some(preset),
                ..cell(0, flags, 0)
            },
            cell(0, 0x0100, 0),
        ];
        plan(
            &OutdoorGrid {
                cells: &cells,
                ..grid
            },
            word_pair(SEED),
        )
    };
    let prepared = OutdoorPreset {
        def: 55,
        files: 5,
        size: [13, 8],
        dt1_mask: 0x0010,
        outdoors: true,
        populate: true,
        scan: PresetScan::Prepared {
            level_draws: 2,
            waypoint_chunks: &[],
            chunk_vis_flags: &[],
        },
    };
    let with_waypoint = |waypoint_chunks| OutdoorPreset {
        scan: PresetScan::Prepared {
            level_draws: 2,
            waypoint_chunks,
            chunk_vis_flags: &[],
        },
        ..prepared
    };
    // Exact multiples of eight still get a padding row in the preset grid.
    // Marking that row changes no emitted room and consumes no extra draw.
    let unmarked = trial(0x0001_0200, prepared).unwrap();
    let padded = trial(0x0001_0200, with_waypoint(&[[1, 1]])).unwrap();
    assert_eq!(padded, unmarked);

    let with_chunk_vis = |chunk_vis_flags| OutdoorPreset {
        scan: PresetScan::Prepared {
            level_draws: 2,
            waypoint_chunks: &[],
            chunk_vis_flags,
        },
        ..prepared
    };
    let marked = trial(
        0x0001_0200,
        with_chunk_vis(&[([1, 0], 0x20), ([1, 0], 0x80)]),
    )
    .unwrap();
    // Rooms are returned in reverse allocation order. Only chunk [1, 0] was marked.
    let flags: Vec<_> = marked.rooms.iter().map(|room| room.flags).collect();
    assert_eq!(flags, [0x0008_00a0, 0x0008_0000]);
    assert_eq!(marked.post_room_seed, word_pair([0x09f0_3dae, 0x5b55_bcf8]));
    assert_eq!(marked.post_room_seed, unmarked.post_room_seed);

    let padded_vis = trial(0x0001_0200, with_chunk_vis(&[([1, 1], 0x20)])).unwrap();
    assert_eq!(padded_vis, unmarked);
    let error = trial(0x0001_0200, with_chunk_vis(&[([1, 2], 0x20)])).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("padded grid"), "{error}");
    let error = trial(0x0001_0200, with_chunk_vis(&[([1, 0], 0x10000)])).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("non-Vis flags"), "{error}");

    let error = trial(0x0001_0200, with_waypoint(&[[1, 2]])).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("padded grid"), "{error}");

    for (flags, files) in [(0x0006_0200, 0), (0x0200, 7)] {
        let error = trial(flags, OutdoorPreset { files, ..prepared }).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.to_string().contains("file slot"), "{error}");
    }
}
