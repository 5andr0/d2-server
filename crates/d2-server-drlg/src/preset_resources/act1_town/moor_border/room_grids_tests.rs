//! Check grids for all 83 Blood Moor rooms. Hash the little-endian bytes of `RoomGrids::words` with
//! 64-bit FNV-1a.

use super::{
    fill_tests::{after_border_border, installed},
    room_grids::RoomGrids,
};
use crate::seed::Seed;

type Outdoor = (usize, usize, &'static [[i32; 5]], [u32; 2]);

// (digest, outdoor: (stamps, shadow tiles, LvlSub preset units, room seed after the stamps))
const GRIDS: [(u64, Option<Outdoor>); 83] = [
    (0x6140c355b521f51d, None),
    (0x437d2752b3309e0e, None),
    (0x486467c65361238c, None),
    (0x6140c355b521f51d, None),
    (0x437d2752b3309e0e, None),
    (0x3996ec0c95b34996, None),
    (0x0793233b5adc3faa, None),
    (0x437d2752b3309e0e, None),
    (0x397605d8f23b3741, None),
    (0x82f96d661fddc2b0, None),
    (0x437d2752b3309e0e, None),
    (0x486467c65361238c, None),
    (0x0c84d7793bbc29a6, None),
    (
        0xf3a796569231d505,
        Some((4, 14, &[], [1238894068, 1695278090])),
    ),
    (0x41a78014f22ce7e0, None),
    (0x07d167b41cc28e08, None),
    (
        0x38242859074acb98,
        Some((7, 14, &[], [1298642957, 369006399])),
    ),
    (0x62a5aeea5c10f69b, None),
    (0x0d743673b8fab74e, None),
    (
        0x8972f560bf2aace3,
        Some((5, 0, &[], [3644204232, 1350096306])),
    ),
    (
        0xd62b14fb346e6b4c,
        Some((2, 14, &[], [1607686837, 717482836])),
    ),
    (
        0x40d6cdccf1a70a57,
        Some((4, 0, &[], [2713794757, 508709217])),
    ),
    (
        0x72e361306cccc8fe,
        Some((7, 0, &[], [4000860115, 1579030526])),
    ),
    (0xac45e8bda7021ce4, None),
    (
        0x5b2f18107fcf8293,
        Some((7, 0, &[], [1309847735, 43351415])),
    ),
    (
        0x599e58ac48e3d75a,
        Some((4, 0, &[], [3871892951, 1349778729])),
    ),
    (
        0x155ece0a24a528ad,
        Some((4, 14, &[], [3832101886, 651985147])),
    ),
    (
        0x3d96e81dce5bc007,
        Some((2, 0, &[], [966153234, 1353867198])),
    ),
    (0x478c7c24dcb6bd36, None),
    (0x645ef7e9f9dcf86c, None),
    (0x8110b6612e7fcae3, None),
    (0xc4814cef21649781, None),
    (
        0x889eba9e422a1846,
        Some((7, 14, &[], [983250767, 750101044])),
    ),
    (0x6a6250b950b25727, None),
    (0xe3e0d7d623c9ac90, None),
    (
        0x4be3b0db8df61587,
        Some((5, 0, &[[2, 81, 0, 12, 27]], [1373535519, 1586276909])),
    ),
    (
        0x57677b938d6673fc,
        Some((6, 14, &[], [3817467863, 124796567])),
    ),
    (0x3692af1de1ef69b7, None),
    (
        0xa6a95a96e458bf0b,
        Some((10, 14, &[], [3311925140, 1759504987])),
    ),
    (0x478c7c24dcb6bd36, None),
    (0x0793233b5adc3faa, None),
    (0x486467c65361238c, None),
    (0x0c84d7793bbc29a6, None),
    (
        0xfb5373749e160d6d,
        Some((2, 14, &[], [3972749523, 379982406])),
    ),
    (
        0xfd8f213a79c01999,
        Some((5, 0, &[], [1726335069, 1246191710])),
    ),
    (0x0c84d7793bbc29a6, None),
    (
        0xf51eb7fe7f121ce7,
        Some((8, 14, &[], [1719268361, 729832698])),
    ),
    (0x12db7a96a67783cd, None),
    (
        0x21a1452ad4f32483,
        Some((8, 0, &[], [3919117142, 444737962])),
    ),
    (
        0xc757fcd9ce61a09e,
        Some((6, 0, &[], [3235678935, 1142288594])),
    ),
    (0x478c7c24dcb6bd36, None),
    (0x7deeadca20611ac3, None),
    (0x41a78014f22ce7e0, None),
    (0x07d167b41cc28e08, None),
    (
        0x0dc857fc0b15495e,
        Some((5, 14, &[[2, 83, 0, 12, 27]], [1861715726, 342369010])),
    ),
    (
        0x09310592fd0a33d1,
        Some((6, 0, &[[2, 84, 0, 27, 22]], [3348729863, 1787187835])),
    ),
    (0xc4d673510e9133ed, None),
    (0xc4814cef21649781, None),
    (
        0xdccaa913b04ebcb4,
        Some((4, 0, &[[2, 83, 0, 17, 17]], [772933539, 721082432])),
    ),
    (
        0x8b84762b9b1b77b6,
        Some((8, 0, &[], [1192543470, 1325739217])),
    ),
    (
        0x52eb17eedb8dbb82,
        Some((6, 14, &[], [2487764505, 1705884204])),
    ),
    (0x478c7c24dcb6bd36, None),
    (0x7deeadca20611ac3, None),
    (
        0x5a9fd8a88560f58e,
        Some((7, 7, &[[2, 2, 0, 22, 27]], [896502135, 1364027374])),
    ),
    (0xd649c12bb2594ae6, Some((5, 0, &[], [203538770, 44236497]))),
    (0xfaaad138f5de1ce2, None),
    (0x99f368c1ff105fa3, None),
    (0xaeceb866f805a5ca, None),
    (0x5dac4bc7d9d52cf4, None),
    (0x8e212c00ab3d371c, None),
    (0xdc9f134c0d1173d6, None),
    (0x3f4873f7c6937bfb, None),
    (0xc4d673510e9133ed, None),
    (0x8110b6612e7fcae3, None),
    (0xdffb4432b3f2b2d1, None),
    (0x55dd5263071c3302, None),
    (0x6e03ded19e817fd4, None),
    (0x645ef7e9f9dcf86c, None),
    (0x55dd5263071c3302, None),
    (0x8110b6612e7fcae3, None),
    (0xdffb4432b3f2b2d1, None),
    (0x55dd5263071c3302, None),
    (0x138a02350cb030f7, None),
];

fn fnv1a(words: &[u32]) -> u64 {
    words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn blood_moor_room_grids_follow_init_grid_cells() {
    let mut data = installed();
    let mut b = after_border_border(&mut data);
    b.link_outdoor_room_exits().unwrap();
    b.spawn_level_presets(&mut data).unwrap();
    let rooms = b.plan_rooms(&mut data).unwrap();
    let grids = b.init_room_grids(&rooms, &mut data).unwrap();
    assert_eq!(grids.len(), GRIDS.len());
    for (i, (room, (digest, outdoor))) in grids.iter().zip(GRIDS).enumerate() {
        match (room, outdoor) {
            (
                RoomGrids::Outdoor {
                    placements,
                    shadows,
                    units,
                    seed,
                    ..
                },
                Some((stamps, tiles, expected_units, expected_seed)),
            ) => {
                assert_eq!(placements.len(), stamps, "room {i}");
                assert_eq!(shadows.len(), tiles, "room {i}");
                let observed: Vec<[i32; 5]> = units
                    .iter()
                    .map(|unit| {
                        [
                            unit.kind,
                            unit.class_id,
                            unit.mode,
                            unit.position[0],
                            unit.position[1],
                        ]
                    })
                    .collect();
                assert_eq!(observed, expected_units, "room {i}");
                assert_eq!(
                    *seed,
                    Seed::from_words(expected_seed[0], expected_seed[1]),
                    "room {i}"
                );
            }
            (RoomGrids::Preset { .. }, None) => {}
            _ => panic!("room {i}: kind differs"),
        }
        assert_eq!(fnv1a(&room.words()), digest, "room {i}");
    }
    // Outdoor room 13: the 8x8 floor stays 0x40002 off the stamps, the border carries OR 4.
    let RoomGrids::Outdoor { floor, wall, .. } = &grids[13] else {
        panic!("room 13 is outdoor");
    };
    assert_eq!(floor[8 * 9 + 8] & 4, 4);
    assert_eq!(wall[8] & 4, 4);
}
