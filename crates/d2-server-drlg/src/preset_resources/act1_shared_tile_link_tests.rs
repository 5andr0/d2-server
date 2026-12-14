use crate::data_source::DataSource;

use super::{
    BLANK, HEIGHT, INVISIBLE, LEVEL_DEFS, MAP, PROJECT_A, PROJECT_B, WARP, WIDTH, definitions, dt1,
    assert_grid_cells, descriptor_trace, expected_grid, level_types, presets, uniform, write_archive,
};
use crate::{
    preset_resources::{
        LEVEL_PRESETS_MEMBER, LEVEL_TYPES_MEMBER,
        act1_town::{
            self,
            rooms::{
                TownRooms,
                tiles::{RealizedTile, RoomTileActivation, RoomTileProjects},
            },
        },
    },
    seed::Seed,
};

const LEFT: usize = 1;
const RIGHT: usize = 0;
const SEAM: [i32; 2] = [176, 786];

#[derive(Clone, Copy)]
enum Scenario {
    FixedFloor,
    LinkedFloorOnWallPlane,
    TwoFloorLayers,
    ShadowInSecondWall,
    LateUnsupportedWarp,
}

fn link_ds1(scenario: Scenario) -> Vec<u8> {
    let count = (WIDTH + 1) * (HEIGHT + 1);
    let at = |x, y| y * (WIDTH + 1) + x;
    let mut floor0 = vec![0; count];
    let mut floor1 = vec![0; count];
    let mut wall0 = vec![0; count];
    let mut orientation0 = vec![0; count];
    let mut wall1 = vec![0; count];
    let orientation1 = vec![0; count];

    // These local floor anchors allocate both active rooms without drawing.
    floor0[at(2, 1)] = 5 << 20 | 2;
    floor0[at(9, 1)] = 5 << 20 | 2;
    match scenario {
        Scenario::FixedFloor => floor0[at(8, 2)] = 7 << 20 | 2,
        Scenario::LinkedFloorOnWallPlane => {
            wall0[at(8, 2)] = 30 << 20 | 2;
            orientation0[at(8, 2)] = 2;
        }
        Scenario::TwoFloorLayers | Scenario::LateUnsupportedWarp => {
            floor0[at(8, 2)] = 30 << 20 | 2;
            floor1[at(8, 2)] = 16 << 20 | 2;
        }
        Scenario::ShadowInSecondWall => {
            wall0[at(8, 2)] = 12 << 20 | 0x0001_0001;
            orientation0[at(8, 2)] = 2;
            wall1[at(8, 2)] = 13 << 20 | 0x0800_0004;
        }
    }

    if matches!(scenario, Scenario::LateUnsupportedWarp) {
        // The floor pass must finish before the left-only warp fails because
        // its wall tile lacks a warp cache entry.
        wall0[at(3, 4)] = (4 << 20) | 1;
        orientation0[at(3, 4)] = 10;
    }

    // Version 18 with two wall layers, two floor layers, no objects or paths.
    [18_i32, WIDTH as i32, HEIGHT as i32, 0, 0, 0, 2, 2]
        .into_iter()
        .chain(wall0)
        .chain(orientation0)
        .chain(wall1)
        .chain(orientation1)
        .chain(floor0)
        .chain(floor1)
        .chain(vec![0; count])
        .chain([0, 0])
        .flat_map(i32::to_le_bytes)
        .collect()
}

fn generated_input(scenario: Scenario, pending_vis: bool) -> (tempfile::TempDir, TownRooms, DataSource) {
    let directory = tempfile::tempdir().unwrap();
    let definitions = definitions();
    let presets = presets(false);
    let types = level_types();
    let ds1 = link_ds1(scenario);
    let primary = dt1(&[
        uniform([0, 5, 0], 0, 0, 0),
        uniform([0, 7, 0], 1, 0, 0x40),
        uniform([0, 7, 0], 1, 0, 0x80),
        uniform([0, 30, 0], 1, 0, 0x80),
        uniform([0, 30, 0], 1, 0, 0x08),
        uniform([0, 16, 0], 1, 0, 0x20),
        uniform([0, 16, 0], 1, 0, 0x10),
        uniform([2, 12, 0], 1, 0, 0x01),
        uniform([2, 12, 0], 1, 0, 0x02),
        uniform([13, 13, 0], 1, 0, 0x20),
        // The warp wall of LateUnsupportedWarp (orientation 10, main 4).
        uniform([10, 4, 0], 1, 0, 0),
    ]);
    let unused = dt1(&[uniform([0, 63, 31], 0, 0, 0)]);
    write_archive(
        directory.path().join("d2data.mpq"),
        &[
            (LEVEL_DEFS, &definitions),
            (LEVEL_PRESETS_MEMBER, &presets),
            (LEVEL_TYPES_MEMBER, &types),
            (MAP, &ds1),
            (PROJECT_A, &primary),
            (PROJECT_B, &unused),
            (BLANK, &unused),
            (INVISIBLE, &unused),
            (WARP, &unused),
        ],
    );
    let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
    let mut rooms = act1_town::load(&mut archives, false, 0x21, 0)
        .unwrap()
        .build_rooms(&mut archives)
        .unwrap();

    assert_eq!((rooms.rooms[LEFT].origin, rooms.rooms[LEFT].size), ([168, 784], [8, 6]));
    assert_eq!((rooms.rooms[RIGHT].origin, rooms.rooms[RIGHT].size), ([176, 784], [3, 6]));
    // Fix each room's reset seed and keep the already-used plan stream distinct.
    for (index, initial) in [(LEFT, 2), (RIGHT, 5)] {
        let room = &mut rooms.rooms[index];
        room.initial_seed = initial;
        room.seed = Seed::from_words(0xdead_beef, 0xface_feed);
        if !pending_vis {
            room.flags &= !0x0ff0;
        }
    }
    if !pending_vis {
        rooms.vis.fill(0);
        rooms.warp.fill(-1);
    }

    (directory, rooms, archives)
}

fn seam_tiles(tiles: &[RealizedTile]) -> Vec<(i32, usize, usize, u16)> {
    tiles
        .iter()
        .filter(|tile| tile.world_tile == SEAM)
        .map(|tile| {
            (
                tile.orientation,
                tile.descriptor.project_slot,
                tile.descriptor.record_index,
                tile.whole_tile_mask,
            )
        })
        .collect()
}

fn assert_update(activation: &RoomTileActivation<'_>, removed: u8, added: u8) {
    let [update] = activation.collision_updates() else {
        panic!("expected exactly one owner descriptor update");
    };
    assert_eq!(update.tile_owner, LEFT);
    assert_eq!(update.world_tile, SEAM);
    assert_eq!(update.removed_masks, [removed; 25]);
    assert_eq!(update.added_masks, [added; 25]);
}

fn assert_right_seam(cells: &[u16], flags: u16) {
    let want = expected_grid([15, 30], &[([0, 2], [flags; 25])]);
    assert_grid_cells(cells, &want, 15);
}

#[test]
fn shared_tile_links_fixed_seam_preserves_first_activation_in_both_orders() {
    for (first, second, first_descriptor, mask, left_post, right_post, left_live, right_live) in [
        (
            LEFT, RIGHT, 2, 0x0080,
            Seed::from_words(0xd58d_2424, 0), Seed::from_words(5, 666),
            Seed::from_words(0x95c9_0fb4, 0x5912_14e4), Seed::from_words(0x15e0_d673, 2),
        ),
        (
            RIGHT, LEFT, 1, 0x0040,
            Seed::from_words(2, 666), Seed::from_words(0x15e0_d673, 2),
            Seed::from_words(0xd58d_2424, 0), Seed::from_words(0xc997_b681, 0x0920_1110),
        ),
    ] {
        let (_directory, rooms, mut archives) = generated_input(Scenario::FixedFloor, false);
        let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
        let mut activation = RoomTileActivation::new(&rooms, &projects);

        // Allocate each room immediately after its tiles, taking the next seed draw.
        activation.activate(first).unwrap();
        activation.allocate_room_seed(first).unwrap();
        assert_eq!(seam_tiles(&activation.room(first).unwrap().floors), [(0, 0, first_descriptor, 0)]);
        assert!(activation.room(second).is_none());
        assert!(activation.room_seed(second).is_none());

        activation.activate(second).unwrap();
        activation.allocate_room_seed(second).unwrap();
        activation.activate(first).unwrap();
        activation.activate(second).unwrap();
        let leader = activation.room(first).unwrap();
        let follower = activation.room(second).unwrap();
        assert_eq!((leader.floors.len(), follower.floors.len()), (2, 1));
        assert_eq!(seam_tiles(&leader.floors), [(0, 0, first_descriptor, 0)]);
        assert!(seam_tiles(&follower.floors).is_empty());
        assert_eq!(activation.room(LEFT).unwrap().post_tile_seed, left_post);
        assert_eq!(activation.room(RIGHT).unwrap().post_tile_seed, right_post);
        assert_eq!(activation.room_seed(LEFT), Some(&left_live));
        assert_eq!(activation.room_seed(RIGHT), Some(&right_live));
        assert!(activation.collision_updates().is_empty());
        let left = activation.compose_same_level_collision(LEFT).unwrap();
        let right = activation.compose_same_level_collision(RIGHT).unwrap();
        assert_eq!((left.origin, left.extent), ([840, 3920], [40, 30]));
        assert_eq!((right.origin, right.extent), ([880, 3920], [15, 30]));
        assert_eq!((left.cross_level_vis_mask, right.cross_level_vis_mask), (0, 0));
        assert_grid_cells(&left.cells, &expected_grid([40, 30], &[]), 40);
        assert_right_seam(&right.cells, mask);
    }
}

#[test]
fn shared_tile_links_skips_newer_incompatible_layer_and_redraws_owner_blank() {
    let (_directory, rooms, mut archives) = generated_input(Scenario::TwoFloorLayers, false);
    let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
    let mut activation = RoomTileActivation::new(&rooms, &projects);
    activation.activate(LEFT).unwrap();
    activation.allocate_room_seed(LEFT).unwrap();

    let pre = activation.room(LEFT).unwrap();
    assert_eq!(seam_tiles(&pre.floors), [(0, 0, 4, 0), (0, 0, 6, 0)]);
    assert_eq!(pre.post_tile_seed, Seed::from_words(0x95c9_0fb4, 0x5912_14e4));
    assert_eq!(activation.room_seed(LEFT), Some(&Seed::from_words(0x62d8_6a68, 0x3e79_6eb7)));

    activation.activate(RIGHT).unwrap();
    activation.allocate_room_seed(RIGHT).unwrap();
    let owner = activation.room(LEFT).unwrap();
    let entering = activation.room(RIGHT).unwrap();
    assert_eq!(seam_tiles(&owner.floors), [(0, 0, 3, 0), (0, 0, 6, 0)]);
    assert_eq!(owner.post_tile_seed, Seed::from_words(0x95c9_0fb4, 0x5912_14e4));
    assert_eq!(activation.room_seed(LEFT), Some(&Seed::from_words(0x674d_d0bf, 0x293a_4757)));
    assert!(seam_tiles(&entering.floors).is_empty());
    assert_eq!(entering.post_tile_seed, Seed::from_words(5, 666));
    assert_eq!(activation.room_seed(RIGHT), Some(&Seed::from_words(0x15e0_d673, 2)));
    assert_right_seam(&activation.compose_same_level_collision(RIGHT).unwrap().cells, 0x0090);
    assert_update(&activation, 0x08, 0x80);
    activation.activate(LEFT).unwrap();
    activation.activate(RIGHT).unwrap();
    assert_eq!(seam_tiles(&activation.room(LEFT).unwrap().floors), [(0, 0, 3, 0), (0, 0, 6, 0)]);
    assert_eq!(activation.room_seed(LEFT), Some(&Seed::from_words(0x674d_d0bf, 0x293a_4757)));
    assert_update(&activation, 0x08, 0x80);
}

#[test]
fn shared_tile_links_uses_newest_compatible_nonfloor_record() {
    let (_directory, rooms, mut archives) = generated_input(Scenario::ShadowInSecondWall, false);
    let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
    let mut activation = RoomTileActivation::new(&rooms, &projects);
    activation.activate(LEFT).unwrap();
    activation.allocate_room_seed(LEFT).unwrap();

    let pre = activation.room(LEFT).unwrap();
    assert_eq!(seam_tiles(&pre.walls), [(2, 0, 8, 0x0004)]);
    assert_eq!(seam_tiles(&pre.roofs), [(13, 0, 9, 0)]);
    assert_eq!(pre.post_tile_seed, Seed::from_words(0x95c9_0fb4, 0x5912_14e4));
    assert_eq!(activation.room_seed(LEFT), Some(&Seed::from_words(0x62d8_6a68, 0x3e79_6eb7)));

    activation.activate(RIGHT).unwrap();
    activation.allocate_room_seed(RIGHT).unwrap();
    let owner = activation.room(LEFT).unwrap();
    let entering = activation.room(RIGHT).unwrap();
    assert_eq!(seam_tiles(&owner.walls), [(2, 0, 8, 0x0004)]);
    assert_eq!(seam_tiles(&owner.roofs), [(2, 0, 7, 0x0004)]);
    assert!(entering.walls.is_empty());
    assert_eq!(seam_tiles(&entering.roofs), [(13, 0, 9, 0)]);
    assert_eq!(owner.post_tile_seed, Seed::from_words(0x95c9_0fb4, 0x5912_14e4));
    assert_eq!(activation.room_seed(LEFT), Some(&Seed::from_words(0x674d_d0bf, 0x293a_4757)));
    assert_eq!(entering.post_tile_seed, Seed::from_words(0x15e0_d673, 2));
    assert_eq!(activation.room_seed(RIGHT), Some(&Seed::from_words(0xc997_b681, 0x0920_1110)));
    assert_right_seam(&activation.compose_same_level_collision(RIGHT).unwrap().cells, 0x0027);
    assert_update(&activation, 0x20, 0x01);
}

#[test]
fn shared_tile_links_unsupported_late_warp_keeps_prior_room_intact() {
    let (_directory, rooms, mut archives) = generated_input(Scenario::LateUnsupportedWarp, false);
    let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
    let mut activation = RoomTileActivation::new(&rooms, &projects);
    activation.activate(RIGHT).unwrap();
    activation.allocate_room_seed(RIGHT).unwrap();

    let pre = activation.room(RIGHT).unwrap();
    let initial_floors = descriptor_trace(&pre.floors);
    let initial_masks: Vec<_> = pre.floors.iter().map(|tile| tile.subtile_masks).collect();
    assert_eq!(seam_tiles(&pre.floors), [(0, 0, 3, 0), (0, 0, 5, 0)]);
    let initial_grid = activation.compose_same_level_collision(RIGHT).unwrap();
    assert_right_seam(&initial_grid.cells, 0x00a0);

    for _ in 0..2 {
        let error = activation.activate(LEFT).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        assert!(activation.room(LEFT).is_none());
        assert!(activation.room_seed(LEFT).is_none());
        let owner = activation.room(RIGHT).unwrap();
        assert_eq!(descriptor_trace(&owner.floors), initial_floors);
        assert_eq!(owner.floors.iter().map(|tile| tile.subtile_masks).collect::<Vec<_>>(), initial_masks);
        assert!(owner.walls.is_empty() && owner.roofs.is_empty());
        assert_eq!(owner.post_tile_seed, Seed::from_words(0xc997_b681, 0x0920_1110));
        assert_eq!(activation.room_seed(RIGHT), Some(&Seed::from_words(0x134e_1255, 0x5415_2ee9)));
        let grid = activation.compose_same_level_collision(RIGHT).unwrap();
        assert_eq!(grid.cells, initial_grid.cells);
        assert!(activation.collision_updates().is_empty());
    }
}

#[test]
fn shared_tile_links_pending_vis_leaves_activation_unpublished() {
    let (_directory, rooms, mut archives) = generated_input(Scenario::FixedFloor, true);
    let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
    let mut activation = RoomTileActivation::new(&rooms, &projects);
    for room in [LEFT, RIGHT] {
        assert_eq!(activation.activate(room).unwrap_err().kind(), std::io::ErrorKind::Unsupported);
        assert!(activation.room(room).is_none());
        assert!(activation.room_seed(room).is_none());
    }
    assert!(activation.collision_updates().is_empty());
}

#[test]
fn shared_tile_links_redraws_blank_floor_carried_on_a_wall_plane() {
    let (_directory, mut rooms, mut archives) =
        generated_input(Scenario::LinkedFloorOnWallPlane, false);
    rooms.rooms[LEFT].initial_seed = 1;
    let projects = RoomTileProjects::load(&rooms, &mut archives).unwrap();
    let mut activation = RoomTileActivation::new(&rooms, &projects);

    activation.activate(LEFT).unwrap();
    activation.allocate_room_seed(LEFT).unwrap();
    let owner = activation.room(LEFT).unwrap();
    assert_eq!(seam_tiles(&owner.floors), [(0, 0, 3, 0)]);
    assert!(seam_tiles(&owner.walls).is_empty());
    assert_eq!(owner.post_tile_seed, Seed::from_words(0x6ac6_935f, 0));
    let before_merge = Seed::from_words(0x2f2e_d81b, 0x2c89_0afd);
    assert_eq!(activation.room_seed(LEFT), Some(&before_merge));

    activation.activate(RIGHT).unwrap();
    activation.allocate_room_seed(RIGHT).unwrap();
    let owner = activation.room(LEFT).unwrap();
    assert_eq!(seam_tiles(&owner.floors), [(0, 0, 4, 0)]);
    assert_eq!(owner.post_tile_seed, Seed::from_words(0x6ac6_935f, 0));
    let after_merge = Seed::from_words(0x2806_87c4, 0x13ad_fe65);
    assert_eq!(activation.room_seed(LEFT), Some(&after_merge));
    assert!(seam_tiles(&activation.room(RIGHT).unwrap().floors).is_empty());
    assert_right_seam(
        &activation
            .compose_same_level_collision(RIGHT)
            .unwrap()
            .cells,
        0x0008,
    );
    assert_update(&activation, 0x80, 0x08);
}
