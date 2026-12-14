use crate::{
    preset_resources::{
        LEVEL_PRESETS_MEMBER, LEVEL_TYPES_MEMBER,
        act1_town::{
            self,
            rooms::{
                TownRooms,
                tiles::{RealizedTile, RoomTileProjects},
            },
        },
        fixtures::write_archive,
    },
    seed::Seed,
};
use crate::data_source::DataSource;

const LEVEL_DEFS: &str = r"data\global\excel\leveldefs.bin";
const MAP: &str = r"DATA\GLOBAL\TILES\generated\tile-realization.ds1";
const PROJECT_A: &str = r"DATA\GLOBAL\TILES\generated\z-priority.dt1";
const PROJECT_B: &str = r"DATA\GLOBAL\TILES\generated\a-secondary.dt1";
const DISABLED: &str = r"DATA\GLOBAL\TILES\generated\disabled.dt1";
const BLANK: &str = r"DATA\GLOBAL\Tiles\Act1\Outdoors\Blank.dt1";
const INVISIBLE: &str = r"DATA\GLOBAL\Tiles\Act1\Barracks\InvisWal.dt1";
const WARP: &str = r"DATA\GLOBAL\Tiles\Act1\Barracks\Warp.dt1";
const WIDTH: usize = 11;
const HEIGHT: usize = 6;
const DS1_CELLS: usize = (WIDTH + 1) * (HEIGHT + 1);

fn put_i32(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn records(count: usize, width: usize) -> Vec<u8> {
    let mut bytes = vec![0; 4 + width * count];
    put_i32(&mut bytes, 0, count as i32);
    bytes
}

fn definitions() -> Vec<u8> {
    let mut bytes = records(18, 0x9c);
    // These are authored table sizes. Preset map dimensions are separate.
    for (level, [width, height]) in [
        (4, [64, 48]),
        (3, [80, 56]),
        (2, [1, 1]),
        (1, [40, 32]),
        (17, [32, 40]),
    ] {
        let start = 4 + level * 0x9c;
        put_i32(&mut bytes, start + 0x0c, width);
        put_i32(&mut bytes, start + 0x18, height);
        let [x, y] = if level == 4 { [320, 704] } else { [20_000, -20_000] };
        put_i32(&mut bytes, start + 0x24, x);
        put_i32(&mut bytes, start + 0x28, y);
        put_i32(&mut bytes, start + 0x30, if level == 1 { 2 } else { 3 });
        put_i32(&mut bytes, start + 0x34, 1);
    }
    let town = 4 + 0x9c;
    put_i32(&mut bytes, town + 0x2c, 4);
    put_i32(&mut bytes, town + 0x48, 2);
    for slot in 0..8 {
        put_i32(&mut bytes, town + 0x68 + 4 * slot, -1);
    }
    put_i32(&mut bytes, town + 0x90, 1);
    bytes
}

fn presets(kill_edge: bool) -> Vec<u8> {
    let mut bytes = records(4, 0x1b0);
    for (ordinal, def, level, files) in [(0, 0, 8, 1), (1, 3, 1, 6), (2, 2, 1, 4), (3, 3, 0, 5)] {
        let start = 4 + ordinal * 0x1b0;
        for (offset, value) in [
            (0x00, def),
            (0x04, level),
            (0x08, 1),
            (0x28, WIDTH as i32),
            (0x2c, HEIGHT as i32),
            (0x40, files),
        ] {
            put_i32(&mut bytes, start + offset, value);
        }
        let name = b"generated/tile-realization.ds1";
        for slot in 0..6 {
            let at = start + 0x44 + slot * 0x3c;
            bytes[at..at + name.len()].copy_from_slice(name);
        }
    }
    let room = 4 + 3 * 0x1b0;
    put_i32(&mut bytes, room + 0x18, i32::from(kill_edge));
    put_i32(&mut bytes, room + 0x1ac, (1 << 1) | (1 << 5));
    bytes
}

fn level_types() -> Vec<u8> {
    let mut bytes = records(2, 0x788);
    for (slot, member) in [
        (1, b"generated/z-priority.dt1".as_slice()),
        (3, b"generated/disabled.dt1".as_slice()),
        (5, b"generated/a-secondary.dt1".as_slice()),
    ] {
        let at = 4 + 0x788 + slot * 0x3c;
        bytes[at..at + member.len()].copy_from_slice(member);
    }
    bytes
}

fn ds1(seam: bool) -> Vec<u8> {
    let index = |x, y| y * (WIDTH + 1) + x;
    let mut wall = [0; DS1_CELLS];
    let mut orientation = [0; DS1_CELLS];
    let mut floor = [0; DS1_CELLS];
    let mut overlay_floor = [0; DS1_CELLS];
    let mut shadow = [0; DS1_CELLS];

    let mut second_wall = [0; DS1_CELLS];
    let mut second_orientation = [0; DS1_CELLS];
    if seam {
        // Wall layer 1 (the second wall) has no forced border bits. The
        // internal X seam is present in both rooms' padded source rectangles.
        for (x, y) in [(8, 2), (WIDTH, 2), (9, HEIGHT)] {
            second_wall[index(x, y)] = 14 << 20 | 1;
            second_orientation[index(x, y)] = 2;
        }
    } else {
        // All nonzero cells are interior to the applicable padded room grid.
        for (x, y, main) in [
            (2, 2, 5),
            (3, 2, 6),
            (4, 2, 7),
            (5, 2, 8),
            (6, 2, 5),
            (9, 2, 9),
            (10, 3, 5),
        ] {
            floor[index(x, y)] = main << 20 | 2;
        }
        overlay_floor[index(2, 2)] = 11 << 20 | 2;
        wall[index(2, 2)] = 12 << 20 | 0x1002_0001;
        orientation[index(2, 2)] = 2;
        shadow[index(2, 2)] = 13 << 20 | 0x0801_0000;
    }

    // Version 18, stored maximum X/Y, act, tag type, dependencies, walls, floors.
    let mut words = vec![18_i32, WIDTH as i32, HEIGHT as i32, 0, 0, 0, 1 + i32::from(seam), 2];
    words.extend(wall);
    words.extend(orientation);
    if seam {
        words.extend(second_wall);
        words.extend(second_orientation);
    }
    words
        .into_iter()
        .chain(floor)
        .chain(overlay_floor)
        .chain(shadow)
        .chain([0, 0]) // Object count and path count.
        .flat_map(i32::to_le_bytes)
        .collect()
}

#[derive(Clone, Copy)]
struct Descriptor {
    key: [i32; 3],
    rarity: i32,
    flags: u16,
    disk_masks: [u8; 25],
}

fn uniform(key: [i32; 3], rarity: i32, flags: u16, mask: u8) -> Descriptor {
    Descriptor {
        key,
        rarity,
        flags,
        disk_masks: [mask; 25],
    }
}

fn dt1(descriptors: &[Descriptor]) -> Vec<u8> {
    let mut bytes = vec![0; 0x114 + 0x60 * descriptors.len()];
    for (offset, word) in [(0, 7), (4, 2), (0x10c, descriptors.len() as i32), (0x110, 0x114)] {
        put_i32(&mut bytes, offset, word);
    }
    for (record, descriptor) in bytes[0x114..].chunks_exact_mut(0x60).zip(descriptors) {
        record[6..8].copy_from_slice(&descriptor.flags.to_le_bytes());
        for (i, word) in descriptor.key.into_iter().enumerate() {
            put_i32(record, 0x14 + 4 * i, word);
        }
        put_i32(record, 0x20, descriptor.rarity);
        record[0x28..0x41].copy_from_slice(&descriptor.disk_masks);
    }
    bytes
}

fn projects(with_fallback: bool) -> [Vec<u8>; 5] {
    let mut wall = uniform([2, 12, 0], 1, 0, 0);
    // The disk rows are bottom-up. These three flags go to distinct corners.
    wall.disk_masks[0] = 0x40;
    wall.disk_masks[20] = 0x80;
    wall.disk_masks[24] = 0x20;
    let mut roof = uniform([13, 13, 0], 1, 0, 0);
    roof.disk_masks[4] = 0x60;

    let mut a = vec![
        uniform([0, 5, 0], 2, 0x8000, 0x02),
        uniform([0, 5, 0], 1, 0x0200, 0x80),
        uniform([0, 6, 0], 0, 0, 0x08),
        uniform([0, 6, 0], 0, 0, 0x20),
        uniform([0, 11, 0], 2, 0, 0x08),
        uniform([2, 12, 0], 1, 0, 0xff),
        wall,
        uniform([0, 9, 0], 1, 0, 0x01), // Oldest key-9 record is outside the cap.
    ];
    a.extend([uniform([0, 9, 0], 0, 0, 0x02); 39]);
    a.push(uniform([0, 9, 0], 0, 0, 0x08));

    let b = [
        uniform([0, 5, 0], 2, 0x4000, 0x40),
        uniform([0, 6, 0], 0, 0, 0x10),
        uniform([0, 7, 0], 1, 0, 0x08),
        uniform([0, 9, 0], 1, 0, 0x04), // Later project also falls outside the cap.
        roof,
        uniform([13, 13, 0], 1, 0, 0xff),
        uniform([2, 14, 0], 1, 0, 0x40),
        uniform([2, 14, 0], 1, 0, 0x20),
    ];
    let filler = [uniform([0, 63, 31], 0, 0, 0)];
    let blank = [
        uniform([10, 0, 0], 9, 0, 0x04),
        uniform([10, 0, 0], 0, 0, 0x10),
    ];
    let invisible = [uniform([10, 0, 0], 9, 0, 0x80)];
    [
        dt1(&a),
        dt1(&b),
        if with_fallback { dt1(&blank) } else { dt1(&filler) },
        if with_fallback { dt1(&invisible) } else { dt1(&filler) },
        dt1(&filler),
    ]
}

#[derive(Clone, Copy)]
enum Input {
    Valid,
    MissingSelectedProject,
    MalformedSelectedProject,
    NoFallbackDescriptor,
    Seam { kill_edge: bool },
}

fn authored_input(input: Input) -> (tempfile::TempDir, TownRooms, DataSource) {
    let directory = tempfile::tempdir().unwrap();
    let definitions = definitions();
    let presets = presets(matches!(input, Input::Seam { kill_edge: true }));
    let level_types = level_types();
    let ds1 = ds1(matches!(input, Input::Seam { .. }));
    let [a, b, blank, invisible, warp] = projects(!matches!(input, Input::NoFallbackDescriptor));

    // Deliberately write the second declared project first. The disabled member
    // would fail DT1 parsing if enumerated from the archive or loaded without its mask.
    let mut members = vec![
        (PROJECT_B, b.as_slice()),
        (LEVEL_DEFS, definitions.as_slice()),
        (LEVEL_PRESETS_MEMBER, presets.as_slice()),
        (LEVEL_TYPES_MEMBER, level_types.as_slice()),
        (MAP, ds1.as_slice()),
        (DISABLED, b"disabled non-DT1".as_slice()),
        (BLANK, blank.as_slice()),
        (INVISIBLE, invisible.as_slice()),
        (WARP, warp.as_slice()),
    ];
    match input {
        Input::MissingSelectedProject => {}
        Input::MalformedSelectedProject => members.push((PROJECT_A, &a[..0x114])),
        _ => members.push((PROJECT_A, a.as_slice())),
    }
    write_archive(directory.path().join("d2data.mpq"), &members);
    let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
    let mut rooms = act1_town::load(&mut archives, false, 0x21, 0)
        .unwrap()
        .build_rooms(&mut archives)
        .unwrap();

    // Fix each room's reset seed before tile selection. A different live
    // seed detects use of the room allocation stream.
    assert_eq!(
        rooms.rooms.iter().map(|room| (room.origin, room.size)).collect::<Vec<_>>(),
        [([176, 784], [3, 6]), ([168, 784], [8, 6])]
    );
    for (room, initial) in rooms.rooms.iter_mut().zip([5, 2]) {
        room.initial_seed = initial;
        room.seed = Seed::from_words(0xdead_beef, 0xface_feed);
    }
    (directory, rooms, archives)
}

fn overlay_world_masks() -> [u16; 25] {
    [
        0x009f, 0x001f, 0x001f, 0x001f, 0x003f,
        0x001f, 0x001f, 0x001f, 0x001f, 0x001f,
        0x001f, 0x001f, 0x001f, 0x001f, 0x001f,
        0x001f, 0x001f, 0x001f, 0x001f, 0x001f,
        0x005f, 0x001f, 0x001f, 0x001f, 0x007f,
    ]
}

fn expected_grid(
    [width, height]: [usize; 2],
    tiles: &[([usize; 2], [u16; 25])],
) -> Vec<u16> {
    let mut result = vec![0; width * height];
    for &([tile_x, tile_y], mask) in tiles {
        for (row, values) in mask.chunks_exact(5).enumerate() {
            let at = (tile_y * 5 + row) * width + tile_x * 5;
            result[at..at + 5].copy_from_slice(values);
        }
    }
    result
}

fn assert_grid_cells(actual: &[u16], expected: &[u16], width: usize) {
    assert_eq!(actual.len(), expected.len());
    if let Some((index, (got, want))) = actual
        .iter()
        .zip(expected)
        .enumerate()
        .find(|(_, (got, want))| got != want)
    {
        panic!(
            "room-local collision ({}, {}): got {got:#06x}, expected {want:#06x}",
            index % width,
            index / width
        );
    }
}

fn descriptor_trace(tiles: &[RealizedTile]) -> Vec<([i32; 2], i32, (usize, usize), u16)> {
    tiles
        .iter()
        .map(|tile| {
            (
                tile.world_tile,
                tile.orientation,
                (tile.descriptor.project_slot, tile.descriptor.record_index),
                tile.whole_tile_mask,
            )
        })
        .collect()
}

#[test]
fn act1_town_tiles_select_variants_and_compose_clipped_room_collision() {
    let (_directory, rooms, mut archives) = authored_input(Input::Valid);
    let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
    let left = rooms.realize_room_tiles(&projects, 1).unwrap();
    let right = rooms.realize_room_tiles(&projects, 0).unwrap();
    let left_again = rooms.realize_room_tiles(&projects, 1).unwrap();

    assert_eq!(left.room_index, 1);
    assert_eq!(right.room_index, 0);
    assert_eq!((left.floors.len(), left.walls.len(), left.roofs.len()), (6, 1, 1));
    assert_eq!((right.floors.len(), right.walls.len(), right.roofs.len()), (2, 0, 0));
    assert_eq!(
        descriptor_trace(&left.floors),
        [
            ([170, 786], 0, (0, 0), 0),
            ([171, 786], 0, (0, 3), 0),
            ([172, 786], 0, (1, 2), 0),
            ([173, 786], 0, (2, 1), 0),
            ([174, 786], 0, (1, 0), 0),
            ([170, 786], 0, (0, 4), 0),
        ]
    );
    assert_eq!(descriptor_trace(&left.walls), [([170, 786], 2, (0, 6), 0x0011)]);
    assert_eq!(descriptor_trace(&left.roofs), [([170, 786], 13, (1, 4), 0x0004)]);
    assert_eq!(
        descriptor_trace(&right.floors),
        [([177, 786], 0, (0, 47), 0), ([178, 787], 0, (1, 0), 0)]
    );
    assert_eq!(left.post_tile_seed, Seed::from_words(0x029a_fa23, 0x6720_d7c5));
    assert_eq!(right.post_tile_seed, Seed::from_words(0x15e0_d673, 2));
    assert_eq!(left_again.post_tile_seed, left.post_tile_seed);
    assert_eq!(descriptor_trace(&left_again.floors), descriptor_trace(&left.floors));
    assert_eq!(descriptor_trace(&left_again.walls), descriptor_trace(&left.walls));
    assert_eq!(descriptor_trace(&left_again.roofs), descriptor_trace(&left.roofs));
    for room in &rooms.rooms {
        assert_eq!(room.seed, Seed::from_words(0xdead_beef, 0xface_feed));
    }

    let realized = [right, left];
    let left_grid = rooms.compose_same_level_collision(1, &realized).unwrap();
    let right_grid = rooms.compose_same_level_collision(0, &realized).unwrap();

    assert_eq!((left_grid.origin, left_grid.extent), ([840, 3920], [40, 30]));
    assert_eq!((right_grid.origin, right_grid.extent), ([880, 3920], [15, 30]));
    assert_eq!((left_grid.cross_level_vis_mask, right_grid.cross_level_vis_mask), (1, 1));
    let expected_left = expected_grid(
        [40, 30],
        &[
            ([2, 2], overlay_world_masks()),
            ([3, 2], [0x0020; 25]),
            ([4, 2], [0x0008; 25]),
            ([5, 2], [0x0010; 25]),
            ([6, 2], [0x0040; 25]),
        ],
    );
    let expected_right = expected_grid(
        [15, 30],
        &[([1, 2], [0x0008; 25]), ([2, 3], [0x0040; 25])],
    );
    assert_grid_cells(&left_grid.cells, &expected_left, 40);
    assert_grid_cells(&right_grid.cells, &expected_right, 15);
}

#[test]
fn act1_town_tiles_fail_on_missing_or_malformed_selected_project() {
    for input in [Input::MissingSelectedProject, Input::MalformedSelectedProject] {
        let (_directory, rooms, mut archives) = authored_input(input);
        assert!(RoomTileProjects::load(&rooms, &mut archives).is_err());
    }
}

#[test]
fn act1_town_tiles_fail_only_in_room_that_needs_absent_fallback() {
    let (_directory, rooms, mut archives) = authored_input(Input::NoFallbackDescriptor);
    let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
    assert!(rooms.realize_room_tiles(&projects, 1).is_err());
    let right = rooms.realize_room_tiles(&projects, 0).unwrap();
    assert_eq!(right.post_tile_seed, Seed::from_words(0x15e0_d673, 2));
    assert_eq!(rooms.rooms[1].seed, Seed::from_words(0xdead_beef, 0xface_feed));
}

#[test]
fn act1_town_tiles_clip_outer_padding_but_combine_same_level_seam() {
    for kill_edge in [false, true] {
        let (_directory, rooms, mut archives) = authored_input(Input::Seam { kill_edge });
        let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
        let left = rooms.realize_room_tiles(&projects, 1).unwrap();
        let right = rooms.realize_room_tiles(&projects, 0).unwrap();
        assert_eq!(left.post_tile_seed, Seed::from_words(0xd58d_2424, 0));
        assert_eq!(descriptor_trace(&left.walls), [([176, 786], 2, (1, 7), 0)]);

        let mut expected = vec![([176, 786], 2, (1, 6), 0)];
        let right_end = if kill_edge {
            Seed::from_words(0x15e0_d673, 2)
        } else {
            expected.extend([([179, 786], 2, (1, 6), 0), ([177, 790], 2, (1, 6), 0)]);
            Seed::from_words(0x134e_1255, 0x5415_2ee9)
        };
        assert_eq!(right.post_tile_seed, right_end);
        assert_eq!(descriptor_trace(&right.walls), expected);

        let realized = [left, right];
        let left_grid = rooms.compose_same_level_collision(1, &realized).unwrap();
        let right_grid = rooms.compose_same_level_collision(0, &realized).unwrap();
        assert_grid_cells(&left_grid.cells, &expected_grid([40, 30], &[]), 40);
        assert_grid_cells(
            &right_grid.cells,
            &expected_grid([15, 30], &[([0, 2], [0x0060; 25])]),
            15,
        );
        assert!(rooms.compose_same_level_collision(0, &realized[1..]).is_err());
    }
}
