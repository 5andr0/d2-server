use std::io::ErrorKind;

use super::{
    ANCHOR, FIRST_SEED, LEVEL_DEFS, SLOT_ONE, level_definitions, level_presets, put_i32, records,
};
use crate::{
    preset_resources::{
        LEVEL_PRESETS_MEMBER, LEVEL_TYPES_MEMBER, DataSource,
        act1_town::{
            load,
            rooms::{
                TownRooms,
                entry::{RoomCollisionSlab, StartMarker},
            },
        },
        fixtures::write_archive,
    },
    seed::Seed,
};

const SLAB_ORIGINS: [[i32; 2]; 3] = [[920, 3920], [880, 3920], [840, 3920]];
const SLAB_SIDE: usize = 40;
const CELL_COUNT: usize = SLAB_SIDE * SLAB_SIDE;
const DOOR: u16 = 0x0800;
const NO_PATH: u16 = 0x1000;
const INITIAL_ROOM: usize = 2;

fn authored_corridor(marker_x: usize) -> TownRooms {
    const WIDTH: usize = 24;
    const HEIGHT: usize = 8;
    let stride = WIDTH + 1;
    let cell_count = stride * (HEIGHT + 1);
    let mut walls = vec![0_i32; cell_count];
    let mut orientation = vec![0_i32; cell_count];
    let marker = 4 * stride + marker_x;
    walls[marker] = (30 << 20) | (1 << 8);
    orientation[marker] = 10;
    let ds1: Vec<_> = [7_i32, WIDTH as i32, HEIGHT as i32, 0, 1]
        .into_iter()
        .chain(walls)
        .chain(orientation)
        .chain(vec![0_i32; cell_count * 2])
        .chain([0])
        .flat_map(i32::to_le_bytes)
        .collect();

    let definitions = level_definitions(ANCHOR);
    let mut presets = level_presets(6, 5);
    let def = 4 + 3 * 0x1b0;
    for (offset, value) in [
        (0x28, WIDTH as i32),
        (0x2c, HEIGHT as i32),
        (0x34, 1),
        (0x1ac, 0),
    ] {
        put_i32(&mut presets, def + offset, value);
    }
    let types = records(0x788, 2);
    let directory = tempfile::tempdir().unwrap();
    write_archive(
        directory.path().join("d2data.mpq"),
        &[
            (LEVEL_DEFS, &definitions),
            (LEVEL_PRESETS_MEMBER, &presets),
            (LEVEL_TYPES_MEMBER, &types),
            (SLOT_ONE, &ds1),
        ],
    );
    let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
    let town = load(&mut archives, false, FIRST_SEED, 0).unwrap();
    assert_eq!(town.origin, [168, 784]);
    let corridor = town.build_rooms(&mut archives).unwrap();
    let geometry: Vec<_> = corridor
        .rooms
        .iter()
        .map(|room| (room.origin, room.size))
        .collect();
    assert_eq!(
        geometry,
        [
            ([184, 784], [8, 8]),
            ([176, 784], [8, 8]),
            ([168, 784], [8, 8])
        ]
    );
    corridor
}

fn same_level_only(mut corridor: TownRooms) -> TownRooms {
    // These authored slabs model a completed same-level projection. The
    // generated town's pending Blood Moor link is exercised separately.
    for room in &mut corridor.rooms {
        room.flags &= !0x0ff0;
    }
    corridor
}

fn select(corridor: &TownRooms, tile: [i32; 2], room_index: usize) -> (Seed, StartMarker) {
    let mut level_seed = corridor.post_room_seed.clone();
    assert_eq!(level_seed, Seed::from_words(0x6902_9B79, 0x4EEF_144A));
    let marker = corridor.select_mode_zero_start(&mut level_seed).unwrap();
    assert_eq!(
        marker,
        StartMarker {
            marker_index: 0,
            tile,
            spawn_type: 1,
            room_index
        }
    );
    assert_committed_seed(corridor, &level_seed);
    (level_seed, marker)
}

fn assert_committed_seed(corridor: &TownRooms, level_seed: &Seed) {
    assert_eq!(level_seed, &Seed::from_words(0xEEFA_C867, 0x2BCC_87C6));
    assert_eq!(
        corridor.post_room_seed,
        Seed::from_words(0x6902_9B79, 0x4EEF_144A)
    );
}

fn slabs(cells: &[Vec<u16>; 3], pending_mask: u8) -> [RoomCollisionSlab<'_>; 3] {
    std::array::from_fn(|room_index| RoomCollisionSlab {
        room_index,
        origin: SLAB_ORIGINS[room_index],
        extent: [SLAB_SIDE; 2],
        cells: &cells[room_index],
        cross_level_vis_mask: pending_mask,
    })
}

fn set_cell(cells: &mut [Vec<u16>; 3], [x, y]: [i32; 2], word: u16) {
    let room = SLAB_ORIGINS
        .iter()
        .position(|&[left, top]| (left..left + 40).contains(&x) && (top..top + 40).contains(&y))
        .unwrap();
    let [left, top] = SLAB_ORIGINS[room];
    cells[room][(y - top) as usize * SLAB_SIDE + (x - left) as usize] = word;
}

fn set_clear_cross(cells: &mut [Vec<u16>; 3], [x, y]: [i32; 2]) {
    for point in [[x, y], [x - 1, y], [x + 1, y], [x, y - 1], [x, y + 1]] {
        set_cell(cells, point, 0);
    }
}

fn assert_placement(
    corridor: &TownRooms,
    marker: &StartMarker,
    cells: &[Vec<u16>; 3],
    room: usize,
    subtile: [i32; 2],
) {
    let placed = corridor
        .place_start_marker(marker, &slabs(cells, 0))
        .unwrap();
    assert_eq!((placed.room, placed.subtile), (room, subtile));
}

fn placement_error(
    corridor: &TownRooms,
    marker: &StartMarker,
    slabs: &[RoomCollisionSlab<'_>],
) -> ErrorKind {
    corridor
        .place_start_marker(marker, slabs)
        .unwrap_err()
        .kind()
}

#[test]
fn start_placement_uses_the_full_player_mask_and_native_tie_order() {
    let corridor = same_level_only(authored_corridor(7));
    let (level_seed, marker) = select(&corridor, [175, 788], INITIAL_ROOM);
    let mut cells = std::array::from_fn(|_| vec![0; CELL_COUNT]);
    // Change only the east arm. The five blocking bits are WALL, NOPLAYER,
    // OBJECT, DOOR and NOPATH. The other eleven bits must leave the point clear.
    for bit in 0..16 {
        set_cell(&mut cells, [879, 3943], 1_u16 << bit);
        let before = cells.clone();
        let subtile = if matches!(bit, 0 | 3 | 10 | 11 | 12) {
            // Left, up and down tie at distance one. Left wins because it is
            // visited first and equal distances cannot replace it.
            [877, 3943]
        } else {
            [878, 3943]
        };
        let placed = corridor
            .place_start_marker(&marker, &slabs(&cells, 0))
            .unwrap();
        assert_eq!(
            (placed.room, placed.subtile),
            (INITIAL_ROOM, subtile),
            "bit {bit}"
        );
        assert_eq!(cells, before);
    }
    assert_committed_seed(&corridor, &level_seed);
}

#[test]
fn start_placement_reads_both_seam_slabs_and_rechecks_the_original_anchor() {
    let corridor = same_level_only(authored_corridor(7));
    let (level_seed, marker) = select(&corridor, [175, 788], INITIAL_ROOM);
    let mut cells = std::array::from_fn(|_| vec![NO_PATH; CELL_COUNT]);
    set_clear_cross(&mut cells, [880, 3943]);
    // Room 1 owns the center, while the west arm reads room 2. This is the
    // only free cross in the first two rings.
    assert_placement(&corridor, &marker, &cells, 1, [880, 3943]);

    set_cell(&mut cells, [879, 3943], DOOR);
    let blocked = cells.clone();
    assert_eq!(
        placement_error(&corridor, &marker, &slabs(&cells, 0)),
        ErrorKind::NotFound
    );
    assert_eq!(cells, blocked);
    assert_committed_seed(&corridor, &level_seed);

    let mut distant = std::array::from_fn(|_| vec![NO_PATH; CELL_COUNT]);
    set_clear_cross(&mut distant, [923, 3943]);
    // The radius-45 search can reach room 0 by walking its cursor through room
    // 1. The original anchor has no direct edge to room 0, so that winner
    // cannot be returned. Entering the same collision map from room 1 can.
    let before = distant.clone();
    assert_eq!(
        placement_error(&corridor, &marker, &slabs(&distant, 0)),
        ErrorKind::NotFound
    );
    let reanchored = same_level_only(authored_corridor(15));
    let (reanchored_seed, reanchored_marker) = select(&reanchored, [183, 788], 1);
    assert_placement(&reanchored, &reanchored_marker, &distant, 0, [923, 3943]);
    assert_eq!(distant, before);
    assert_committed_seed(&corridor, &level_seed);
    assert_committed_seed(&reanchored, &reanchored_seed);
}

#[test]
fn start_placement_refuses_stale_markers_and_misaligned_or_missing_slabs() {
    let corridor = same_level_only(authored_corridor(7));
    let (level_seed, marker) = select(&corridor, [175, 788], INITIAL_ROOM);
    let cells = std::array::from_fn(|_| vec![0; CELL_COUNT]);
    let before = cells.clone();
    let aligned = slabs(&cells, 0);
    for (label, marker_index, tile, spawn_type, room_index) in [
        ("index", 1, [175, 788], 1, INITIAL_ROOM),
        ("tile", 0, [174, 788], 1, INITIAL_ROOM),
        ("type", 0, [175, 788], 0, INITIAL_ROOM),
        ("room", 0, [175, 788], 1, 1),
    ] {
        let stale = StartMarker {
            marker_index,
            tile,
            spawn_type,
            room_index,
        };
        assert_eq!(
            placement_error(&corridor, &stale, &aligned),
            ErrorKind::InvalidData,
            "stale marker {label}"
        );
    }

    assert_eq!(
        placement_error(&corridor, &marker, &aligned[..2]),
        ErrorKind::InvalidData
    );
    // Change the far slab, which the clear desired cross would never read.
    // The plan must still reject any missing or misidentified input slot.
    let mut wrong_index = slabs(&cells, 0);
    wrong_index[0].room_index = 1;
    assert_eq!(
        placement_error(&corridor, &marker, &wrong_index),
        ErrorKind::InvalidData
    );

    let mut wrong_order = slabs(&cells, 0);
    wrong_order.swap(0, 1);
    assert_eq!(
        placement_error(&corridor, &marker, &wrong_order),
        ErrorKind::InvalidData
    );

    let mut wrong_origin = slabs(&cells, 0);
    wrong_origin[0].origin[0] += 1;
    assert_eq!(
        placement_error(&corridor, &marker, &wrong_origin),
        ErrorKind::InvalidData
    );

    let mut wrong_extent = slabs(&cells, 0);
    wrong_extent[0].extent = [20, 80];
    assert_eq!(
        placement_error(&corridor, &marker, &wrong_extent),
        ErrorKind::InvalidData
    );

    let mut short_cells = slabs(&cells, 0);
    short_cells[0].cells = &cells[0][..CELL_COUNT - 1];
    assert_eq!(
        placement_error(&corridor, &marker, &short_cells),
        ErrorKind::InvalidData
    );

    assert_eq!(cells, before);
    assert_committed_seed(&corridor, &level_seed);
    assert_placement(&corridor, &marker, &cells, INITIAL_ROOM, [878, 3943]);
}

#[test]
fn start_placement_refuses_pending_vis_even_with_clear_slabs() {
    let corridor = authored_corridor(7);
    let (level_seed, marker) = select(&corridor, [175, 788], INITIAL_ROOM);
    let cells = std::array::from_fn(|_| vec![0; CELL_COUNT]);
    let before = cells.clone();
    let near = corridor.same_level_near_rooms(INITIAL_ROOM).unwrap();
    assert_eq!(near.room_indices, [2, 1]);
    assert_eq!(near.cross_level_vis_mask, 1);

    let error = corridor
        .place_start_marker(&marker, &slabs(&cells, 1))
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.to_string().contains("cross-level Vis"), "{error}");
    assert_eq!(
        placement_error(&corridor, &marker, &slabs(&cells, 0)),
        ErrorKind::InvalidData
    );
    assert_eq!(cells, before);
    assert_committed_seed(&corridor, &level_seed);
}
