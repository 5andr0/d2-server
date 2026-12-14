use std::io::ErrorKind;

use super::{
    ANCHOR, FIRST_SEED, LEVEL_DEFS, SCAN, SLOT_ONE, build, level_definitions, level_presets,
    put_i32, records,
};
use crate::{
    preset_resources::{
        LEVEL_PRESETS_MEMBER, LEVEL_TYPES_MEMBER, DataSource,
        act1_town::{
            load,
            rooms::{SpawnPoint, TownRooms, entry::StartMarker},
        },
        fixtures::write_archive,
    },
    seed::Seed,
};

fn authored_three_by_three() -> TownRooms {
    const SIDE: i32 = 24;
    let stride = (SIDE + 1) as usize;
    let cells = stride * stride;
    let mut walls = vec![0_i32; cells];
    let mut orientations = vec![0_i32; cells];
    for (x, y, orientation, style, sub) in [
        (23, 23, 11, 30, 0),
        (9, 1, 10, 32, 9),
        (1, 1, 10, 30, 1),
        (23, 15, 11, 31, 0),
        (8, 8, 10, 30, 4),
    ] {
        let index = y * stride + x;
        walls[index] = (style << 20) | (sub << 8);
        orientations[index] = orientation;
    }
    let ds1: Vec<_> = [7_i32, SIDE, SIDE, 0, 1]
        .into_iter()
        .chain(walls)
        .chain(orientations)
        .chain(vec![0_i32; cells * 2])
        .chain([0])
        .flat_map(i32::to_le_bytes)
        .collect();
    let definitions = level_definitions(ANCHOR);
    let mut presets = level_presets(6, 5);
    let def = 4 + 3 * 0x1b0;
    for (offset, value) in [(0x28, SIDE), (0x2c, SIDE), (0x34, 1), (0x1ac, 0)] {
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
    assert_eq!(town.map_size, [SIDE, SIDE]);
    town.build_rooms(&mut archives).unwrap()
}

#[test]
fn mode_zero_draws_for_one_group_match_and_reuses_the_live_seed() {
    // The existing 11x10 file registers [10, 3, 7, 11]. Only type 3 matches.
    let one = build(SCAN, &[], &[]).unwrap();
    let mut seed = one.post_room_seed.clone();
    assert_eq!(seed, Seed::from_words(0xEEFA_C867, 0x2BCC_87C6));
    assert_eq!(
        one.select_mode_zero_start(&mut seed).unwrap(),
        StartMarker {
            marker_index: 1,
            tile: [177, 785],
            spawn_type: 3,
            room_index: 2,
        }
    );
    assert_eq!(seed, Seed::from_words(0xC92C_AF09, 0x63AD_3416));

    // The three-by-three file registers [1, 10, 4, 5, 0]. The three matches
    // are at physical indices 0, 2 and 4. The stream draws residues 0 then 2.
    let three = authored_three_by_three();
    let mut seed = three.post_room_seed.clone();
    assert_eq!(seed, Seed::from_words(0xBB9A_5EA3, 0x4295_B695));
    assert_eq!(
        three.select_mode_zero_start(&mut seed).unwrap(),
        StartMarker {
            marker_index: 0,
            tile: [169, 785],
            spawn_type: 1,
            room_index: 8,
        }
    );
    assert_eq!(seed, Seed::from_words(0x25AE_3A04, 0x4E3F_6EAC));
    assert_eq!(
        three.select_mode_zero_start(&mut seed).unwrap(),
        StartMarker {
            marker_index: 4,
            tile: [191, 807],
            spawn_type: 0,
            room_index: 0,
        }
    );
    assert_eq!(seed, Seed::from_words(0xD50C_53C0, 0x0FB7_5E15));
    assert_eq!(
        three.post_room_seed,
        Seed::from_words(0xBB9A_5EA3, 0x4295_B695)
    );
}

#[test]
fn mode_zero_falls_back_without_draw_and_commits_draw_before_containment_check() {
    let mut layout = build(SCAN, &[], &[]).unwrap();
    let mut seed = layout.post_room_seed.clone();
    layout.spawn_points = vec![
        SpawnPoint {
            tile: [176, 792],
            spawn_type: 5,
        },
        SpawnPoint {
            tile: [169, 785],
            spawn_type: 10,
        },
    ];
    // Both axes are shared room edges. Only the bottom-right room contains
    // this marker under the half-open containment rule.
    assert_eq!(
        layout.select_mode_zero_start(&mut seed).unwrap(),
        StartMarker {
            marker_index: 0,
            tile: [176, 792],
            spawn_type: 5,
            room_index: 0,
        }
    );
    assert_eq!(seed, Seed::from_words(0xEEFA_C867, 0x2BCC_87C6));

    layout.spawn_points = vec![SpawnPoint {
        tile: [179, 792],
        spawn_type: 0,
    }];
    let error = layout.select_mode_zero_start(&mut seed).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(
        error.to_string().contains("outside the planned rooms"),
        "{error}"
    );
    assert_eq!(seed, Seed::from_words(0xC92C_AF09, 0x63AD_3416));
}

#[test]
fn mode_zero_rejects_unavailable_position_markers_without_drawing() {
    let mut layout = build(SCAN, &[], &[]).unwrap();
    let mut seed = layout.post_room_seed.clone();
    layout.town.level_definition.position = false;
    let error = layout.select_mode_zero_start(&mut seed).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.to_string().contains("Position=0"), "{error}");
    assert_eq!(seed, Seed::from_words(0xEEFA_C867, 0x2BCC_87C6));

    layout.town.level_definition.position = true;
    layout.spawn_points.clear();
    let error = layout.select_mode_zero_start(&mut seed).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(
        error.to_string().contains("registered DS1 start marker"),
        "{error}"
    );
    assert_eq!(seed, Seed::from_words(0xEEFA_C867, 0x2BCC_87C6));

    layout.spawn_points.push(SpawnPoint {
        tile: [169, 785],
        spawn_type: 14,
    });
    let error = layout.select_mode_zero_start(&mut seed).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("spawn type 14"), "{error}");
    assert_eq!(seed, Seed::from_words(0xEEFA_C867, 0x2BCC_87C6));
}

#[test]
fn same_level_near_rooms_reorders_prepended_three_by_three_with_self() {
    let layout = authored_three_by_three();
    assert_eq!(layout.rooms.len(), 9);
    assert_eq!(layout.rooms[4].origin, [176, 792]);
    let center = layout.same_level_near_rooms(4).unwrap();
    assert_eq!(center.room_indices, [8, 5, 7, 6, 2, 4, 3, 1, 0]);
    assert_eq!(center.cross_level_vis_mask, 1);

    assert_eq!(layout.rooms[0].origin, [184, 800]);
    let corner = layout.same_level_near_rooms(0).unwrap();
    assert_eq!(corner.room_indices, [4, 1, 3, 0]);
    assert_eq!(corner.cross_level_vis_mask, 1);
}

#[test]
fn same_level_near_rooms_apply_strict_gaps_before_pending_vis_gate() {
    let mut layout = authored_three_by_three();
    // Generated room chunks touch. Replace their geometry to test gaps of
    // exactly five and six tiles on either side.
    let boundary_rooms = [
        ([190, 792], [4, 4]), // +X gap 6
        ([189, 805], [4, 3]), // +X and +Y gaps 5
        ([176, 806], [4, 4]), // +Y gap 6
        ([167, 792], [4, 8]), // -X gap 5
        ([166, 792], [4, 8]), // -X gap 6
        ([176, 792], [8, 8]), // self
    ];
    layout.rooms.truncate(boundary_rooms.len());
    for (room, (origin, size)) in layout.rooms.iter_mut().zip(boundary_rooms) {
        room.origin = origin;
        room.size = size;
    }
    layout.rooms[5].flags = 0x0080_0000;
    let near = layout.same_level_near_rooms(5).unwrap();
    assert_eq!(near.cross_level_vis_mask, 0);
    assert_eq!(near.require_complete().unwrap(), [3, 5, 1]);

    layout.vis[7] = 17;
    layout.warp[7] = -1;
    layout.rooms[5].flags |= 0x0810;
    let near = layout.same_level_near_rooms(5).unwrap();
    assert_eq!(near.room_indices, [3, 5, 1]);
    assert_eq!(near.cross_level_vis_mask, 0x81);
    let error = near.require_complete().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.to_string().contains("mask 0x81"), "{error}");

    let error = layout.same_level_near_rooms(6).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[path = "act1_start_placement_tests.rs"]
mod act1_start_placement_tests;
