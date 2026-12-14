//! Check archive selection and room ownership for a cold east entrance.
use std::{collections::BTreeMap, path::PathBuf};

use crate::data_source::DataSource;

use super::act1_town::{
    cold_room::{self, CommittedTownStart},
    rooms::tiles::RoomTileActivation,
};
use crate::seed::Seed;

#[path = "act1_cold_room_digest.rs"]
mod digest;
use digest::sha256_hex;

const INSTALLED_MEMBERS: &[(&str, &str, usize, &str)] = &[
    (
        r"data\global\excel\leveldefs.bin",
        "Patch_D2.mpq",
        21376,
        "eeb6a9a485cdb217007c3aee1c20a7974466f2966f5b2a6ff210e5555e18e77c",
    ),
    (
        r"data\global\excel\lvlprest.bin",
        "Patch_D2.mpq",
        471316,
        "bdb6b98a648de5fde9cf1e587a28140786960d7fceba4b8064ef5584ec199c30",
    ),
    (
        r"data\global\excel\lvltypes.bin",
        "Patch_D2.mpq",
        69412,
        "9399f78364f96ef4bbd3971f808ada15af810dde65c76e9b9132128c8e2c3ece",
    ),
    (
        r"data\global\excel\objects.bin",
        "Patch_D2.mpq",
        256708,
        "8a4c980e3f1a777d2c390d8a71dde4a76974ca5bf2ac8cd7b8766db1ea7f8639",
    ),
    (
        r"data\global\excel\monpreset.bin",
        "Patch_D2.mpq",
        920,
        "a61f484c591d4e76fb82dc9de467207a01cabb0996d38813ffae677bb79c0931",
    ),
    (
        r"data\global\excel\monstats.bin",
        "Patch_D2.mpq",
        311220,
        "b8c6b72df4c7825a43da33d3e533f2e7e14b268b01c6236e82ab2d800fc75584",
    ),
    (
        r"data\global\excel\superuniques.bin",
        "Patch_D2.mpq",
        3436,
        "239ac86c98186a4e0a7f7ab65531658e87e2b780f36387a1a141d545f083e0e1",
    ),
    (
        r"data\global\tiles\Act1\Town\TownN1.ds1",
        "d2data.mpq",
        57652,
        "d4b39b1b4fefa6c7099bd0caf82e7464be0ea5f6ab8641dfbb20c19c34663654",
    ),
    (
        r"data\global\tiles\Act1\Town\TownE1.ds1",
        "d2exp.mpq",
        57691,
        "0b6c775d3a01def7db7eb51f2341835685b2e1e33ae8f0099c4bd35dde87b9d9",
    ),
    (
        r"data\global\tiles\Act1\Town\TownS1.ds1",
        "d2exp.mpq",
        57719,
        "7fe60de36c8a39c23deb16eccf59605664971aaae4de2c8bd775abe66c267f0b",
    ),
    (
        r"data\global\tiles\Act1\Town\TownW1.ds1",
        "d2exp.mpq",
        57747,
        "a10b157d91dcc1bc744444b817aa970c2f74aa47aca8ea39448d223bcbcc23a9",
    ),
    (
        r"data\global\tiles\Act1\Town\Floor.dt1",
        "d2data.mpq",
        1008003,
        "54bed226ef48e11dee81e0091273efbf1385e86e670e35fd4f1899fb87ad2f5c",
    ),
    (
        r"data\global\tiles\Act1\Town\Objects.dt1",
        "d2data.mpq",
        661515,
        "c51e476c3aa555f445c9b60bbc4413bf95cd36488e989ae76aada7490fd606df",
    ),
    (
        r"data\global\tiles\Act1\Town\Fence.dt1",
        "d2data.mpq",
        423367,
        "95f28e56fb302a902eab331d84711b8cd05b7a9063e17b458c11ef1b9083156e",
    ),
    (
        r"data\global\tiles\Act1\Outdoors\River.dt1",
        "d2data.mpq",
        316344,
        "d9186042835796a1a244c3002af448cdf489eefec7519c5182fd30a549e94811",
    ),
    (
        r"data\global\tiles\Act1\Outdoors\stonewall.dt1",
        "d2data.mpq",
        439569,
        "d7bd437137dfacce498faf9767cb1c5d167f24f5a87e4774434e8d51ff8463f3",
    ),
    (
        r"data\global\tiles\Act1\Town\trees.dt1",
        "d2data.mpq",
        511673,
        "66d77eec2b4d80c576a3f05a6670f8b050f5f002f231cff8ab86bad121edcf8c",
    ),
    (
        r"data\global\tiles\Act1\Outdoors\Objects.dt1",
        "d2data.mpq",
        338205,
        "78291fe1227a1549f0c8f803440374fa1b48f2e11c4c69ce82b439f4b1dcce87",
    ),
    (
        r"data\global\tiles\Act1\Outdoors\TreeGroups.dt1",
        "d2data.mpq",
        505504,
        "5c78cbc2a41ca0f08b6802717c0f4662ce412a48aff25c108c8e25f5aec99733",
    ),
    (
        r"data\global\tiles\Act1\Outdoors\Bridge.dt1",
        "d2data.mpq",
        448423,
        "97ecd7c72b33466986be64a33d83a91bc0538b8537b6c9483d4a4e7891dd60fd",
    ),
    (
        r"data\global\tiles\act1\outdoors\blank.dt1",
        "d2data.mpq",
        14268,
        "b95da5943b7195f7bc6c160b3864e6b8202095bd0d53f4821a2035dc5e915d44",
    ),
    (
        r"data\global\tiles\act1\barracks\inviswal.dt1",
        "d2data.mpq",
        173302,
        "eda55aa563a407113c72b4f38ce5d3ef44b74c93a06c243beae60163ed2da81f",
    ),
    (
        r"data\global\tiles\act1\barracks\warp.dt1",
        "d2data.mpq",
        658158,
        "85a1354373bdb78fef7489558ee3755b363be308056f99552368e7d31b6f7401",
    ),
];
const COLLISION_SHA: &str = "4c4f100da7230fcf6b1523c23bb668420c66e721729faf76642cf87cb44bb9c3";
const TILES_SHA: &str = "581db3501d404dfba04bade4d7d6d52ac5244d49f5c2659d4da7523b599dda97";
const NEAR: [usize; 9] = [32, 25, 31, 30, 18, 24, 23, 17, 16];

fn installed() -> DataSource {
    let path =
        PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}

fn east() -> CommittedTownStart {
    CommittedTownStart {
        direction: 1,
        town_origin: [864, 912],
        moor_origin: Some([920, 904]),
        drlg_start_seed: 0x4053_b4e9,
    }
}

/// The map-seed-3 Blood Moor extent (12 x 7 outdoor cells).
const EAST_MOOR_SIZE: [i32; 2] = [96, 56];

// Compute draws independently of the production seed implementation. The level
// fork preserves both words, while each new room starts with high word 666.
fn step((low, high): (u32, u32)) -> (u32, u32) {
    let value = u64::from(low) * 0x6ac6_90c5 + u64::from(high);
    (value as u32, (value >> 32) as u32)
}

fn stored_slab(cells: &[u16]) -> String {
    sha256_hex(
        &cells
            .iter()
            .copied()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_overlay_and_physical_town_slots_match_the_installed_winners() {
    let mut archives = installed();
    for &(path, archive, bytes, sha) in INSTALLED_MEMBERS {
        let winner = archives.read(path).unwrap().unwrap();
        assert!(
            winner.archive.eq_ignore_ascii_case(archive),
            "{path}: {}",
            winner.archive
        );
        assert_eq!(winner.bytes.len(), bytes, "{path}");
        assert_eq!(sha256_hex(&winner.bytes), sha, "{path}");
    }
    let table = archives
        .read(r"data\global\excel\lvlprest.bin")
        .unwrap()
        .unwrap();
    let mut rows = table.bytes[4..].chunks_exact(0x1b0);
    let first = rows
        .position(|row| row[4..8] == 1_i32.to_le_bytes())
        .unwrap();
    assert_eq!(first, 1);
    let row = &table.bytes[4 + 0x1b0..4 + 2 * 0x1b0];
    assert_eq!(row[0..4], 1_i32.to_le_bytes());
    assert_eq!(row[0x40..0x44], 0_i32.to_le_bytes());
    for (slot, (name, _, _, _)) in INSTALLED_MEMBERS[7..11].iter().enumerate() {
        let start = 0x44 + 60 * slot;
        let field = &row[start..start + 60];
        let nul = field.iter().position(|&b| b == 0).unwrap();
        let declared = std::str::from_utf8(&field[..nul])
            .unwrap()
            .replace('/', "\\");
        assert!(
            format!(r"data\global\tiles\{declared}").eq_ignore_ascii_case(name),
            "physical slot {slot}"
        );
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn first_owned_east_room_keeps_native_draw_order_and_exact_cold_terrain() {
    let mut archives = installed();
    let cold = cold_room::load(&mut archives, east(), EAST_MOOR_SIZE).unwrap();
    let town = &cold.plan.town;
    assert_eq!(town.origin, [864, 912]);
    assert_eq!(town.map_size, [56, 40]);
    assert_eq!(town.file_slot, 1);
    assert_eq!(town.preliminary_file_slot, None);
    assert_eq!(town.map_file_candidate, 0);
    assert_eq!(town.preset_definition.files, 0);
    assert_eq!(town.preset_definition.dt1_mask, 0x3bf);
    assert!(town.member.archive.eq_ignore_ascii_case("d2exp.mpq"));
    assert!(
        town.member
            .name
            .eq_ignore_ascii_case(INSTALLED_MEMBERS[8].0)
    );
    assert_eq!(town.dt1.len(), 12);
    for (slot, (declaration, &(name, archive, bytes, _))) in
        town.dt1.iter().zip(&INSTALLED_MEMBERS[11..]).enumerate()
    {
        assert!(declaration.name.eq_ignore_ascii_case(name));
        let project = cold.projects.member_for_slot(slot).unwrap();
        assert!(project.name.eq_ignore_ascii_case(name));
        assert!(project.archive.eq_ignore_ascii_case(archive));
        assert_eq!(project.decoded_bytes, bytes);
    }

    let reset = Seed::from_words(0x4053_b4ea, 666);
    assert_eq!(town.level_reset_seed, reset);
    assert_eq!(town.post_map_seed, reset);
    assert_eq!(cold.plan.post_scan_seed, reset);
    let mut level = (0x4053_b4ea, 666);
    assert_eq!(cold.plan.rooms.len(), 35);
    for (i, room) in cold.plan.rooms.iter().rev().enumerate() {
        level = step(level);
        let fork = step((level.0, 666));
        assert_eq!(
            room.origin,
            [864 + 8 * (i % 7) as i32, 912 + 8 * (i / 7) as i32]
        );
        assert_eq!(room.size, [8, 8]);
        assert_eq!(room.initial_seed, fork.0);
        assert_eq!(room.seed, Seed::from_words(fork.0, fork.1));
        assert_eq!(room.flags & 0x10, 0x10);
        if i == 10 {
            assert_eq!(level, (0xa0f8_9be2, 0x5112_a92d));
            assert_eq!(fork, (0xdbcb_1784, 0x4323_cbdb));
        }
    }
    assert_eq!(
        cold.plan.post_room_seed,
        Seed::from_words(0x6930_b916, 0x6a0a_0de6)
    );
    assert_eq!(cold.level_seed, Seed::from_words(0x07a8_dbd4, 0x2bdf_c3cf));
    assert_eq!(cold.plan.vis[0], 2);
    assert_eq!(cold.plan.warp[0], -1);
    let markers: Vec<_> = cold
        .plan
        .spawn_points
        .iter()
        .map(|p| (p.spawn_type, p.tile))
        .collect();
    assert_eq!(
        markers,
        [(0, [894, 925]), (10, [896, 925]), (11, [898, 932])]
    );
    assert_eq!(
        (
            cold.marker.marker_index,
            cold.marker.spawn_type,
            cold.marker.tile,
            cold.marker.room_index
        ),
        (0, 0, [894, 925], 24)
    );
    let units = cold.plan.preset_units.as_ref().unwrap();
    assert_eq!(units.len(), 43);
    let owned: Vec<_> = units
        .iter()
        .filter(|u| (4440..4480).contains(&u.position[0]) && (4600..4640).contains(&u.position[1]))
        .map(|u| (u.source_index, u.class_id))
        .collect();
    assert_eq!(
        owned,
        [(2, 155), (3, 267), (10, 37), (29, 37), (31, 36), (39, 149)]
    );

    assert_eq!(cold.logical_near, NEAR);
    assert_eq!(cold.active_near, [24]);
    let owner = &cold.plan.rooms[24];
    let x_gap = |room: &super::act1_town::rooms::RoomPlan| 920 - (room.origin[0] + room.size[0]);
    assert_eq!(x_gap(owner), 24);
    assert_eq!(
        cold.logical_near
            .iter()
            .map(|&i| x_gap(&cold.plan.rooms[i]))
            .min(),
        Some(16)
    );
    let ordinary = cold.plan.same_level_near_rooms(24).unwrap();
    assert_eq!(ordinary.room_indices, NEAR);
    assert_eq!(ordinary.cross_level_vis_mask, 1);
    assert!(ordinary.require_complete().is_err());

    let tiles = &cold.tiles;
    assert_eq!(tiles.room_index, 24);
    assert_eq!(
        (tiles.floors.len(), tiles.walls.len(), tiles.roofs.len()),
        (81, 22, 0)
    );
    let mut selected = Vec::new();
    for tile in tiles.floors.iter().chain(&tiles.walls).chain(&tiles.roofs) {
        for value in [
            tile.world_tile[0],
            tile.world_tile[1],
            tile.orientation,
            tile.descriptor.project_slot as i32,
            tile.descriptor.record_index as i32,
        ] {
            selected.extend_from_slice(&value.to_le_bytes());
        }
    }
    assert_eq!(sha256_hex(&selected), TILES_SHA);
    let after_seventy = (0..70).fold((0xdbcb_1784, 666), |seed, _| step(seed));
    assert_eq!(after_seventy, (0x20aa_5af5, 0x49f1_ff53));
    assert_eq!(
        tiles.post_tile_seed,
        Seed::from_words(after_seventy.0, after_seventy.1)
    );
    assert_eq!(cold.room_seed, Seed::from_words(0x0bb1_cddc, 0x0d9f_dfe5));
    assert_eq!(cold.active_seed, Seed::from_words(0x0bb1_cddc, 666));

    let slab = &cold.collision;
    assert_eq!(
        (slab.room_index, slab.origin, slab.extent),
        (24, [4440, 4600], [40, 40])
    );
    assert_eq!(slab.cells.len(), 1600);
    assert_eq!(slab.cross_level_vis_mask, 0);
    assert_eq!(stored_slab(&slab.cells), COLLISION_SHA);
    let mut histogram = BTreeMap::new();
    for &mask in &slab.cells {
        *histogram.entry(mask).or_insert(0usize) += 1;
    }
    assert_eq!(
        histogram,
        BTreeMap::from([(0, 1146), (1, 189), (5, 15), (16, 188), (17, 26), (21, 36)])
    );
    assert_eq!(
        (cold.placement.room, cold.placement.subtile),
        (24, [4473, 4628])
    );
    for (x, y) in [(33, 28), (32, 28), (34, 28), (33, 27), (33, 29)] {
        assert_eq!(slab.cells[y * 40 + x], 0);
    }

    // Only cold placement can use geometry alone. Ordinary activation must
    // resolve visibility links and leave the room inspectable on failure.
    let mut ordinary = RoomTileActivation::new(&cold.plan, &cold.projects);
    assert_eq!(
        ordinary.activate(24).unwrap_err().kind(),
        std::io::ErrorKind::Unsupported
    );
    assert!(ordinary.room(24).is_none());
    assert!(ordinary.room_seed(24).is_none());
    assert!(ordinary.collision_updates().is_empty());
    assert_eq!(stored_slab(&cold.collision.cells), COLLISION_SHA);
    assert_eq!(cold.room_seed, Seed::from_words(0x0bb1_cddc, 0x0d9f_dfe5));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn missing_moor_and_unsupported_geometry_do_not_return_cold_ownership() {
    let mut archives = installed();
    for (start, moor_size) in [
        (CommittedTownStart { moor_origin: None, ..east() }, EAST_MOOR_SIZE),
        (
            // Genuine north layout of map seed 16. The marker neighborhood touches the Moor
            // along Y, so its collision needs the generated Blood Moor rooms.
            CommittedTownStart {
                direction: 0,
                town_origin: [1104, 1176],
                moor_origin: Some([1064, 1120]),
                drlg_start_seed: 0xac69_0eea,
            },
            [96, 56],
        ),
        (CommittedTownStart { direction: 4, ..east() }, EAST_MOOR_SIZE),
        // A Moor beside the marker's east neighbor (logical room 24 ends at X=896).
        (CommittedTownStart { moor_origin: Some([896, 904]), ..east() }, EAST_MOOR_SIZE),
    ] {
        assert_eq!(
            cold_room::load(&mut archives, start, moor_size).unwrap_err().kind(),
            std::io::ErrorKind::Unsupported,
            "{start:?}"
        );
    }
}

#[test]
fn malformed_committed_level_shapes_refuse_before_preset_loading() {
    // Only the generated leveldefs member exists. Fall-through into preset
    // loading would yield a different error and fail these controls.
    for (count, drlg, level_type, town_size, reason) in [
        (2, 3, 2, [56, 40], "missing Blood Moor level definition"),
        (
            3,
            2,
            2,
            [56, 40],
            "Blood Moor requires the Act I wilderness emitter",
        ),
        (
            3,
            3,
            1,
            [56, 40],
            "Blood Moor requires the Act I wilderness emitter",
        ),
        (3, 3, 2, [48, 40], "unqualified Rogue Encampment extent"),
        (3, 3, 2, [56, 48], "unqualified Rogue Encampment extent"),
    ] {
        let mut defs = vec![0; 4 + count * 0x9c];
        defs[..4].copy_from_slice(&(count as u32).to_le_bytes());
        let mut set = |row: usize, offset: usize, word: i32| {
            let start = 4 + row * 0x9c + offset;
            defs[start..start + 4].copy_from_slice(&word.to_le_bytes());
        };
        set(1, 0x0c, town_size[0]);
        set(1, 0x18, town_size[1]);
        if count > 2 {
            set(2, 0x30, drlg);
            set(2, 0x34, level_type);
        }
        let dir = tempfile::tempdir().unwrap();
        super::fixtures::write_archive(
            dir.path().join("d2data.mpq"),
            &[(r"data\global\excel\leveldefs.bin", &defs)],
        );
        let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
        let err = cold_room::load(&mut archives, east(), EAST_MOOR_SIZE).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(err.to_string(), reason);
    }
}
