//! Activate all 83 Blood Moor rooms in list order and in reverse. Each row checks the 64-bit FNV-1a
//! digests of room words and collision cells, the number of cells with bit 1 and the active seed's
//! low word (high word 666). Shared border edits change 20 tile digests and two collision digests
//! between orders.

use super::{
    fill_tests::{after_border_border, installed},
    room_tiles::{MoorTileStage, room_words},
};

fn fnv1a(words: &[u32]) -> u64 {
    words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

const NATIVE: [(u64, u64, u32, Option<u32>); 83] = [
    (0x2cdf87e2a3cdcccc, 0x92456cb8183d5610, 1375, Some(0x49b47b14)),
    (0x185cd5354506d97c, 0xe1e5c54bf520b261, 1000, Some(0xb2484019)),
    (0xa64aec79f7c5b545, 0x959d42497ce72034, 1409, Some(0x9e39bf42)),
    (0xdf90c1a44d7f70c1, 0x92456cb8183d5610, 1375, Some(0x2e56810c)),
    (0xbf92da14ec7e6296, 0xe1e5c54bf520b261, 1000, Some(0x6bfa95d4)),
    (0x4fbf4615de2764ad, 0xc54ad68183cfd475, 1282, Some(0xe5004630)),
    (0x4063403a1cbee274, 0x6adc371f94bd6225, 1262, Some(0x5d855e60)),
    (0xb9341536cc6b7af8, 0xe1e5c54bf520b261, 1000, Some(0x4ce6e2cd)),
    (0xc88eef5b57633126, 0x8179cfbf9d85bcf5, 1008, Some(0xaf950045)),
    (0xe7dc346e775c22e7, 0xb6b87c982556ee84, 1003, Some(0x510a8137)),
    (0x78a18a7e7e939d81, 0xe1e5c54bf520b261, 1000, Some(0xdf6d20fa)),
    (0x7ba780c0c88db4c1, 0x959d42497ce72034, 1409, Some(0x96efd327)),
    (0x9988bc989ec2d041, 0x6ac8f931b2696b25, 1000, Some(0x794903d7)),
    (0xacc445ffeafd121c, 0xd694718c0bbb0125, 2, Some(0x188bc267)),
    (0xad4dec680b15b477, 0xe294fc4629ddf855, 718, Some(0xe9c186fd)),
    (0xf9002eb0563bddf9, 0x581402cca1916604, 643, Some(0xe452ec9d)),
    (0xcffde7e10f78fcb1, 0x99376a89362cdef4, 133, Some(0xa13f60c5)),
    (0x5a4fcf0d72cce121, 0xc6330222d55fade1, 596, Some(0xd12fe7a9)),
    (0x4844c328ea3d75f2, 0xef23dafacad8d291, 566, Some(0x3bc9e8a3)),
    (0xadc5d844feba3c85, 0x64dffcf7a384ddc4, 123, Some(0x209c2a09)),
    (0x5062b57ed63066a5, 0x0bb66249793cb9f5, 2, Some(0x5ae7565f)),
    (0x698872ad76576742, 0x06bdbae7e4218d65, 76, Some(0x0d273e3e)),
    (0x5e69749c40e78b68, 0x4d388c208f1fc757, 158, Some(0x2d425f22)),
    (0xe7830214e082a547, 0x2940db5304d69795, 344, Some(0xde1a413e)),
    (0x69320cb0168a27b6, 0xc567f0cc3e8c5344, 103, Some(0xf36dcc92)),
    (0x0f7cf8db1751481c, 0x03e45f440dd55734, 79, Some(0xbaf1bc1c)),
    (0xfe8cc40fa890c5c2, 0x6533678bee840af5, 2, Some(0xb9b7e06f)),
    (0x228fe2598b543c71, 0x265381081e05b925, 0, Some(0xb13076cc)),
    (0x3bfdb54369352aec, 0x056cd87a3652e015, 760, Some(0x0db5e8cb)),
    (0x0002b7c4a0ee7f17, 0x2308cae93843b564, 1301, Some(0xed62a471)),
    (0x51a37d6c7ab659d2, 0x060a1ab0c5030305, 1086, Some(0x8fb944fc)),
    (0xf8b62cd91a80f450, 0x572263f0f2a0c151, 708, Some(0x4da263a0)),
    (0x328502e63dbb04b4, 0xc6d9d3527b77f9b4, 89, Some(0xbd6583a7)),
    (0x4595312dbdb2140a, 0xf496f382e0df08f4, 205, Some(0xb93dd811)),
    (0xe60067bf0c3b920c, 0xc99ce9ddbb76a445, 1004, Some(0xf7c041c9)),
    (0x4388363185729568, 0x08be76fdbb8ae435, 122, Some(0xde1251d2)),
    (0xd6b7f7361a4baf16, 0xedfa70b32fa680c5, 110, Some(0x052f1567)),
    (0xfc01a382829ce657, 0x88ef5c6df5cc7720, 307, Some(0x91216932)),
    (0x3e2e11be5ce8023b, 0x0f587ad94de822f5, 168, Some(0xb4424763)),
    (0x698e3093965e047f, 0x056cd87a3652e015, 760, Some(0xe6c591d0)),
    (0x55f0d9de061358e3, 0x6adc371f94bd6225, 1262, Some(0x894ee55f)),
    (0x5bbe30f51de9f4b7, 0x959d42497ce72034, 1409, Some(0x2385a8b9)),
    (0xde64f402fd63a467, 0x6ac8f931b2696b25, 1000, Some(0x55411455)),
    (0x87fb6483ec52146f, 0x0c73477648faf0b5, 2, Some(0x7633d2c7)),
    (0xcbb2729c2d221980, 0xd001bee175efad14, 129, Some(0xe146d284)),
    (0x116bc901baf3b727, 0x6ac8f931b2696b25, 1000, Some(0xefc6785b)),
    (0x179bc121a572f28d, 0xc05b87d766272324, 57, Some(0x014739f7)),
    (0xf3286c6c6727a0f2, 0x148c1d3b73ddec22, 145, Some(0x01ca670c)),
    (0xd114cd87652c418a, 0xb9368f466f7388e2, 225, Some(0xeb3ef66d)),
    (0xcdc5bcf2b6fcb025, 0x82d2f78bcddb3df5, 172, Some(0x049a21f5)),
    (0x9927a1f6a0ddb827, 0x056cd87a3652e015, 760, Some(0x52c7fa95)),
    (0xd8458b6371b8a2fc, 0x4ec57f14353cf874, 687, Some(0x14038af0)),
    (0xdc6c4d4b0c3f8127, 0x603409ee7cd2f954, 711, Some(0xcf248cc2)),
    (0x1cfd6ac5e088972e, 0x581402cca1916604, 643, Some(0xb301915c)),
    (0xd1ee5b244ea785ce, 0x2fc2827bb73bcf04, 55, Some(0xd09646c4)),
    (0xe3ca163e8757ab67, 0x2331fc9862bc7f54, 137, Some(0xa3ae4d92)),
    (0x7ca36783dc6d7d22, 0x52e7a73dd4187910, 1413, Some(0x4a9f60af)),
    (0x6b6a1409725b4a5b, 0xa5d38cf198c411f0, 705, Some(0x5a25b6ff)),
    (0x3616d097ad735fec, 0x13a3e82057d7bd54, 73, Some(0x4403aa29)),
    (0x8534d29f612d5ae8, 0x5d9e25ad60a27344, 151, Some(0x605a862b)),
    (0x1296e791e14a6599, 0x071eaeb07ce92014, 99, Some(0xf59f3af5)),
    (0xd9b73b37f172b603, 0x056cd87a3652e015, 760, Some(0x8d1c70d9)),
    (0xd5e7ce1484b41699, 0x4ec57f14353cf874, 687, Some(0xa528ce04)),
    (0xe5ec5996fa3ec6d3, 0x10584b7421461c81, 114, Some(0x1f1a8b33)),
    (0xcc05d5f769af5d5d, 0xefe216d911b5eb85, 134, Some(0xb372aa25)),
    (0xf514cb6ff8124410, 0x5bba75eed0c70094, 51, Some(0x4f69c6fd)),
    (0x279e39bd91e9211f, 0xcb9322c87c9cd605, 48, Some(0x22e8504e)),
    (0x0a6a5e53f29d1ed2, 0x484dece4cc206624, 701, Some(0xd338cc86)),
    (0x94e8c976ecbfe6fa, 0x7501636cb8119725, 0, Some(0xf5d40def)),
    (0x174c3271f31d0f67, 0x8d466df4088acff5, 6, Some(0xdda34fad)),
    (0x94224091bde613c6, 0x8b93121d7f5e3395, 2, Some(0x4efbfe25)),
    (0x7691801673ff1ec1, 0xa81afadd16171134, 761, Some(0x930057de)),
    (0x4ce16e7eff89b963, 0x52e7a73dd4187910, 1413, Some(0x01dbcb8a)),
    (0x6e623f31f2fa4a58, 0x5a9c23c9f7d29dd5, 1088, Some(0x48baced5)),
    (0xcd9dea24383306f8, 0x03e31f9a6bda2d65, 1080, Some(0x855e2982)),
    (0x76dbf42a767bc086, 0x13e2bb11178d0ff5, 1086, Some(0xf037b955)),
    (0xb1fb35315fbea004, 0xc4c755714d4469e4, 1327, Some(0x4efa8b81)),
    (0x8fe16d9effd484c3, 0x2308cae93843b564, 1301, Some(0xa0673a98)),
    (0x71bee717a8767a27, 0x13e2bb11178d0ff5, 1086, Some(0x54b0b701)),
    (0x6e399c3d73c74edd, 0x3b50236ed0b0e005, 1084, Some(0xf17440f9)),
    (0xf876803bc17398fd, 0x03e31f9a6bda2d65, 1080, Some(0x00935281)),
    (0xf135c5c9e6aa7fa5, 0x13e2bb11178d0ff5, 1086, Some(0xfe23df80)),
    (0x45ee461f9e0fb4b7, 0xe3a0bf206f382674, 1431, Some(0x3c079285)),
];

const REVERSE: [(u64, u64, u32, Option<u32>); 83] = [
    (0x2cdf87e2a3cdcccc, 0x92456cb8183d5610, 1375, Some(0x49b47b14)),
    (0x185cd5354506d97c, 0xe1e5c54bf520b261, 1000, Some(0xb2484019)),
    (0xa64aec79f7c5b545, 0x959d42497ce72034, 1409, Some(0x9e39bf42)),
    (0xdf90c1a44d7f70c1, 0x92456cb8183d5610, 1375, Some(0x2e56810c)),
    (0xbf92da14ec7e6296, 0xe1e5c54bf520b261, 1000, Some(0x6bfa95d4)),
    (0x4fbf4615de2764ad, 0xc54ad68183cfd475, 1282, Some(0xe5004630)),
    (0x4063403a1cbee274, 0x6adc371f94bd6225, 1262, Some(0x5d855e60)),
    (0xb9341536cc6b7af8, 0xe1e5c54bf520b261, 1000, Some(0x4ce6e2cd)),
    (0xc88eef5b57633126, 0x8179cfbf9d85bcf5, 1008, Some(0xaf950045)),
    (0xe7dc346e775c22e7, 0xb6b87c982556ee84, 1003, Some(0x510a8137)),
    (0x78a18a7e7e939d81, 0xe1e5c54bf520b261, 1000, Some(0xdf6d20fa)),
    (0x7ba780c0c88db4c1, 0x959d42497ce72034, 1409, Some(0x96efd327)),
    (0x9988bc989ec2d041, 0x6ac8f931b2696b25, 1000, Some(0x794903d7)),
    (0xacc445ffeafd121c, 0xd694718c0bbb0125, 2, Some(0x188bc267)),
    (0xad4dec680b15b477, 0xe294fc4629ddf855, 718, Some(0xe9c186fd)),
    (0xf9002eb0563bddf9, 0x581402cca1916604, 643, Some(0xe452ec9d)),
    (0xea200242ff3adf36, 0x99376a89362cdef4, 133, Some(0x4fba3546)),
    (0x5a4fcf0d72cce121, 0xc6330222d55fade1, 596, Some(0xd12fe7a9)),
    (0x12a94fe6db2ab683, 0xef23dafacad8d291, 566, Some(0x9fb684f6)),
    (0x2776457dc15672f0, 0x64dffcf7a384ddc4, 123, Some(0x209c2a09)),
    (0x0d345ffceb9e06b2, 0x0bb66249793cb9f5, 2, Some(0x5ae7565f)),
    (0xf254616e5ec15f95, 0x415d963067a689f5, 80, Some(0xc6c8ebb1)),
    (0x33a9ffdd0c0b1163, 0xf3d68e92c80324d7, 154, Some(0xa75cba7d)),
    (0x856c6bcbe62900c9, 0x2940db5304d69795, 344, Some(0x75cbe526)),
    (0x1e37da6fbf92b776, 0xc567f0cc3e8c5344, 103, Some(0xf36dcc92)),
    (0xd56b8c2794227ec1, 0x03e45f440dd55734, 79, Some(0x71b54b79)),
    (0xcd5f20a72d2cec41, 0x6533678bee840af5, 2, Some(0xb9b7e06f)),
    (0x2e431b2f95be583f, 0x265381081e05b925, 0, Some(0x6a4d62b7)),
    (0x3bfdb54369352aec, 0x056cd87a3652e015, 760, Some(0x0db5e8cb)),
    (0x0002b7c4a0ee7f17, 0x2308cae93843b564, 1301, Some(0xed62a471)),
    (0x51a37d6c7ab659d2, 0x060a1ab0c5030305, 1086, Some(0x8fb944fc)),
    (0xf8b62cd91a80f450, 0x572263f0f2a0c151, 708, Some(0x4da263a0)),
    (0xf6712a719318a607, 0xc6d9d3527b77f9b4, 89, Some(0xe4fd3a02)),
    (0x4595312dbdb2140a, 0xf496f382e0df08f4, 205, Some(0xb93dd811)),
    (0xe60067bf0c3b920c, 0xc99ce9ddbb76a445, 1004, Some(0xf7c041c9)),
    (0x4388363185729568, 0x08be76fdbb8ae435, 122, Some(0xde1251d2)),
    (0x717e5bb1bc85a25c, 0xedfa70b32fa680c5, 110, Some(0x9d9386b3)),
    (0xfc01a382829ce657, 0x88ef5c6df5cc7720, 307, Some(0x91216932)),
    (0x3e2e11be5ce8023b, 0x0f587ad94de822f5, 168, Some(0xb4424763)),
    (0x698e3093965e047f, 0x056cd87a3652e015, 760, Some(0xe6c591d0)),
    (0x55f0d9de061358e3, 0x6adc371f94bd6225, 1262, Some(0x894ee55f)),
    (0x5bbe30f51de9f4b7, 0x959d42497ce72034, 1409, Some(0x2385a8b9)),
    (0xde64f402fd63a467, 0x6ac8f931b2696b25, 1000, Some(0x55411455)),
    (0x5bc67f40142ba73c, 0x0c73477648faf0b5, 2, Some(0xab318409)),
    (0x2af6b9da61442b50, 0xd001bee175efad14, 129, Some(0x73b69cf3)),
    (0x116bc901baf3b727, 0x6ac8f931b2696b25, 1000, Some(0xefc6785b)),
    (0x179bc121a572f28d, 0xc05b87d766272324, 57, Some(0x014739f7)),
    (0xf3286c6c6727a0f2, 0x148c1d3b73ddec22, 145, Some(0x01ca670c)),
    (0xd114cd87652c418a, 0xb9368f466f7388e2, 225, Some(0xeb3ef66d)),
    (0xcdc5bcf2b6fcb025, 0x82d2f78bcddb3df5, 172, Some(0x049a21f5)),
    (0x9927a1f6a0ddb827, 0x056cd87a3652e015, 760, Some(0x52c7fa95)),
    (0xd8458b6371b8a2fc, 0x4ec57f14353cf874, 687, Some(0x14038af0)),
    (0xdc6c4d4b0c3f8127, 0x603409ee7cd2f954, 711, Some(0xcf248cc2)),
    (0x1cfd6ac5e088972e, 0x581402cca1916604, 643, Some(0xb301915c)),
    (0xd1ee5b244ea785ce, 0x2fc2827bb73bcf04, 55, Some(0xd09646c4)),
    (0xe3ca163e8757ab67, 0x2331fc9862bc7f54, 137, Some(0xa3ae4d92)),
    (0x7ca36783dc6d7d22, 0x52e7a73dd4187910, 1413, Some(0x4a9f60af)),
    (0x6b6a1409725b4a5b, 0xa5d38cf198c411f0, 705, Some(0x5a25b6ff)),
    (0x3616d097ad735fec, 0x13a3e82057d7bd54, 73, Some(0x4403aa29)),
    (0x8534d29f612d5ae8, 0x5d9e25ad60a27344, 151, Some(0x605a862b)),
    (0x1296e791e14a6599, 0x071eaeb07ce92014, 99, Some(0xf59f3af5)),
    (0xd9b73b37f172b603, 0x056cd87a3652e015, 760, Some(0x8d1c70d9)),
    (0xd5e7ce1484b41699, 0x4ec57f14353cf874, 687, Some(0xa528ce04)),
    (0xe5ec5996fa3ec6d3, 0x10584b7421461c81, 114, Some(0x1f1a8b33)),
    (0xcc05d5f769af5d5d, 0xefe216d911b5eb85, 134, Some(0xb372aa25)),
    (0xf514cb6ff8124410, 0x5bba75eed0c70094, 51, Some(0x4f69c6fd)),
    (0x279e39bd91e9211f, 0xcb9322c87c9cd605, 48, Some(0x22e8504e)),
    (0x62418840d3bc9eca, 0x484dece4cc206624, 701, Some(0x82d79093)),
    (0x97a05adcf2ea3927, 0x7501636cb8119725, 0, Some(0xf5d40def)),
    (0x0d18fb5ed190f1e7, 0x8d466df4088acff5, 6, Some(0x0e857022)),
    (0xf70a1d48e1883648, 0x8b93121d7f5e3395, 2, Some(0x2cb6bf38)),
    (0x81c0986e2a3f1dfb, 0xa81afadd16171134, 761, Some(0x5660b6a7)),
    (0x4ce16e7eff89b963, 0x52e7a73dd4187910, 1413, Some(0x01dbcb8a)),
    (0x6e623f31f2fa4a58, 0x5a9c23c9f7d29dd5, 1088, Some(0x48baced5)),
    (0xcd9dea24383306f8, 0x03e31f9a6bda2d65, 1080, Some(0x855e2982)),
    (0x76dbf42a767bc086, 0x13e2bb11178d0ff5, 1086, Some(0xf037b955)),
    (0xb1fb35315fbea004, 0xc4c755714d4469e4, 1327, Some(0x4efa8b81)),
    (0x8fe16d9effd484c3, 0x2308cae93843b564, 1301, Some(0xa0673a98)),
    (0x71bee717a8767a27, 0x13e2bb11178d0ff5, 1086, Some(0x54b0b701)),
    (0x6e399c3d73c74edd, 0x3b50236ed0b0e005, 1084, Some(0xf17440f9)),
    (0xf876803bc17398fd, 0x03e31f9a6bda2d65, 1080, Some(0x00935281)),
    (0xf135c5c9e6aa7fa5, 0x13e2bb11178d0ff5, 1086, Some(0xfe23df80)),
    (0x45ee461f9e0fb4b7, 0xe3a0bf206f382674, 1431, Some(0x3c079285)),
];

fn stage() -> MoorTileStage {
    let mut data = installed();
    let mut b = after_border_border(&mut data);
    b.link_outdoor_room_exits().unwrap();
    b.spawn_level_presets(&mut data).unwrap();
    let rooms = b.plan_rooms(&mut data).unwrap();
    b.room_tile_stage(&rooms, &mut data).unwrap()
}

fn check(stage: &MoorTileStage, expected: &[(u64, u64, u32, Option<u32>); 83], order: &str) {
    assert_eq!(stage.rooms.len(), expected.len());
    for (i, (room, &(tiles, collision, blocked, active))) in stage.rooms.iter().zip(expected).enumerate() {
        let observed_active = room.active.as_ref().map(|active| active.seed.words());
        assert_eq!(observed_active, active.map(|low| (low, 666)), "{order} room {i}");
        let cells: Vec<u32> = room
            .active
            .as_ref()
            .map(|active| active.cells.iter().map(|&cell| u32::from(cell)).collect())
            .unwrap_or_default();
        assert_eq!(fnv1a(&room_words(room, fnv1a)), tiles, "{order} room {i} tiles");
        assert_eq!(fnv1a(&cells), collision, "{order} room {i} collision");
        assert_eq!(
            cells.iter().filter(|&&cell| cell & 1 != 0).count() as u32,
            blocked,
            "{order} room {i} blocked"
        );
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn blood_moor_room_tiles_follow_initialize_room_ex() {
    let mut native = stage();
    for room in 0..83 {
        native.activate(room).unwrap();
    }
    check(&native, &NATIVE, "native");
    // Check the Den of Evil entrance's warp preset and cached floors.
    let den = &native.rooms[37];
    assert_eq!(den.units, vec![[5, 2, 0, 14, 21]]);
    assert!(den.warp_flag);
    assert_eq!(den.floors.len(), 68);
    assert_eq!(
        native.rooms.iter().filter(|room| !room.units.is_empty()).count(),
        1
    );
    // A second activation is a no-op.
    native.activate(0).unwrap();
    check(&native, &NATIVE, "native again");

    let mut reverse = stage();
    for room in (0..83).rev() {
        reverse.activate(room).unwrap();
    }
    check(&reverse, &REVERSE, "reverse");
}
