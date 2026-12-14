//! Maze preset selection, replacement rules and tile-to-unit mappings.

/// Match a source preset and specify its replacement, file and fallback direction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ReplaceRule {
    pub(crate) source_preset: i32,
    pub(crate) dest_preset: i32,
    pub(crate) dest_picked_file: i32,
    pub(crate) direction: u32,
}

const fn rule(source_preset: i32, dest_preset: i32, dest_picked_file: i32, direction: u32) -> ReplaceRule {
    ReplaceRule { source_preset, dest_preset, dest_picked_file, direction }
}

/// Preset IDs by four-bit exit mask for level types 0xe, 0xf and 0x17.
pub(crate) const MAZE_PRESET_LOOKUP: [[i32; 3]; 16] = [
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 0],
    [0x164, 0x168, 0x293],
    [0x163, 0x167, 0x294],
    [0, 0, 0],
    [0, 0, 0],
    [0x165, 0x169, 0x295],
    [0x162, 0x166, 0x296],
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 0],
];

/// Preset IDs by four-bit exit mask for level types 0x20 and 0x23.
pub(crate) const MAZE_PRESET_LOOKUP_EXT: [[i32; 2]; 16] = [
    [0, 0],
    [0, 0x420],
    [0, 0x41f],
    [0, 0x421],
    [0, 0x41e],
    [0x415, 0],
    [0x414, 0],
    [0, 0],
    [0, 0x41d],
    [0x413, 0],
    [0x412, 0],
    [0, 0],
    [0, 0x422],
    [0, 0],
    [0, 0],
    [0, 0],
];

/// Starting presets by unused direction for tombs (0x11) and Worldstone (0x22).
pub(crate) const WORLDSTONE_TOMB_START: [[i32; 2]; 4] = [
    [0x1bf, 0x433],
    [0x1bc, 0x435],
    [0x1be, 0x434],
    [0x1bd, 0x432],
];

/// Two (preset, direction, variant) triples for each of four lava layouts.
pub(crate) const ACT5_LAVA_PRESETS: [u32; 24] = [
    0x41e, 0x1, 0x0, 0x41d, 0x3, 0x1,
    0x41e, 0x1, 0x1, 0x41d, 0x3, 0x0,
    0x41f, 0x0, 0x1, 0x420, 0x2, 0x0,
    0x41f, 0x0, 0x0, 0x420, 0x2, 0x1,
];

// Act I caves.
pub(crate) const CAVES_A: [ReplaceRule; 4] = [
    rule(0x3c, 0x56, -1, 3), rule(0x36, 0x54, -1, 0), rule(0x38, 0x55, -1, 1), rule(0x35, 0x53, -1, 2),
];
pub(crate) const CAVES_B: [ReplaceRule; 4] = [
    rule(0x3c, 0x62, -1, 3), rule(0x36, 0x60, -1, 0), rule(0x38, 0x61, -1, 1), rule(0x35, 0x5f, -1, 2),
];
pub(crate) const CAVES_C: [ReplaceRule; 4] = [
    rule(0x3c, 0x5e, -1, 3), rule(0x36, 0x5c, -1, 0), rule(0x38, 0x5d, -1, 1), rule(0x35, 0x5b, -1, 2),
];
pub(crate) const CAVES_D: [ReplaceRule; 4] = [
    rule(0x3c, 0x66, -1, 3), rule(0x36, 0x64, -1, 0), rule(0x38, 0x65, -1, 1), rule(0x35, 0x63, -1, 2),
];
pub(crate) const CAVES_E: [ReplaceRule; 4] = [
    rule(0x3c, 0x5a, -1, 3), rule(0x36, 0x58, -1, 0), rule(0x38, 0x59, -1, 1), rule(0x35, 0x57, -1, 2),
];

// Act I crypts.
pub(crate) const CRYPT_A: [ReplaceRule; 4] = [
    rule(0x74, 0x8e, -1, 3), rule(0x6e, 0x8c, -1, 0), rule(0x70, 0x8d, -1, 1), rule(0x6d, 0x8b, -1, 2),
];
pub(crate) const CRYPT_B: [ReplaceRule; 4] = [
    rule(0x74, 0x96, -1, 3), rule(0x6e, 0x94, -1, 0), rule(0x70, 0x95, -1, 1), rule(0x6d, 0x93, -1, 2),
];
pub(crate) const CRYPT_C: [ReplaceRule; 4] = [
    rule(0x74, 0x9a, -1, 3), rule(0x6e, 0x98, -1, 0), rule(0x70, 0x99, -1, 1), rule(0x6d, 0x97, -1, 2),
];
pub(crate) const CRYPT_D: [ReplaceRule; 4] = [
    rule(0x74, 0x92, -1, 3), rule(0x6e, 0x90, -1, 0), rule(0x70, 0x91, -1, 1), rule(0x6d, 0x8f, -1, 2),
];

// Act I jail.
pub(crate) const JAIL_E: [ReplaceRule; 4] = [
    rule(0xd5, 0xef, -1, 3), rule(0xcf, 0xed, -1, 0), rule(0xd1, 0xee, -1, 1), rule(0xce, 0xec, -1, 2),
];
pub(crate) const JAIL_A: [ReplaceRule; 4] = [
    rule(0xd5, 0xf7, -1, 3), rule(0xcf, 0xf5, -1, 0), rule(0xd1, 0xf6, -1, 1), rule(0xce, 0xf4, -1, 2),
];
pub(crate) const JAIL_B: [ReplaceRule; 4] = [
    rule(0xd5, 0xf3, -1, 3), rule(0xcf, 0xf1, -1, 0), rule(0xd1, 0xf2, -1, 1), rule(0xce, 0xf0, -1, 2),
];
pub(crate) const JAIL_C: [ReplaceRule; 4] = [
    rule(0xd5, 0xfb, -1, 3), rule(0xcf, 0xf9, -1, 0), rule(0xd1, 0xfa, -1, 1), rule(0xce, 0xf8, -1, 2),
];
pub(crate) const JAIL_D: [ReplaceRule; 4] = [
    rule(0xd5, 0xff, -1, 3), rule(0xcf, 0xfd, -1, 0), rule(0xd1, 0xfe, -1, 1), rule(0xce, 0xfc, -1, 2),
];

// Act I catacombs.
pub(crate) const CATACOMBS_A: [ReplaceRule; 4] = [
    rule(0x109, 0x126, -1, 3), rule(0x103, 0x124, -1, 0), rule(0x105, 0x125, -1, 1), rule(0x102, 0x123, -1, 2),
];
pub(crate) const CATACOMBS_B: [ReplaceRule; 4] = [
    rule(0x109, 0x12a, -1, 3), rule(0x103, 0x128, -1, 0), rule(0x105, 0x129, -1, 1), rule(0x102, 0x127, -1, 2),
];

// Act I barracks.
pub(crate) const BARRACKS_A: [ReplaceRule; 4] = [
    rule(0xaf, 0xc9, -1, 3), rule(0xa9, 0xc7, -1, 0), rule(0xab, 0xc8, -1, 1), rule(0xa8, 0xc6, -1, 2),
];
pub(crate) const BARRACKS_B: [ReplaceRule; 4] = [
    rule(0xaf, 0xcd, -1, 3), rule(0xa9, 0xcb, -1, 0), rule(0xab, 0xcc, -1, 1), rule(0xa8, 0xca, -1, 2),
];

// Act II sewers.
pub(crate) const SEWER_AREA: [ReplaceRule; 4] = [
    rule(0x135, 0x14f, -1, 3), rule(0x12f, 0x14d, -1, 0), rule(0x131, 0x14e, -1, 1), rule(0x12e, 0x14c, -1, 2),
];
pub(crate) const SEWER_C: [ReplaceRule; 4] = [
    rule(0x135, 0x154, -1, 3), rule(0x12f, 0x152, -1, 0), rule(0x131, 0x153, -1, 1), rule(0x12e, 0x151, -1, 2),
];
pub(crate) const SEWER_D: [ReplaceRule; 4] = [
    rule(0x135, 0x15c, -1, 3), rule(0x12f, 0x15a, -1, 0), rule(0x131, 0x15b, -1, 1), rule(0x12e, 0x159, -1, 2),
];
pub(crate) const SEWER_A: [ReplaceRule; 4] = [
    rule(0x135, 0x158, -1, 3), rule(0x12f, 0x156, -1, 0), rule(0x131, 0x157, -1, 1), rule(0x12e, 0x155, -1, 2),
];
pub(crate) const SEWER_B: [ReplaceRule; 4] = [
    rule(0x135, 0x160, -1, 3), rule(0x12f, 0x15e, -1, 0), rule(0x131, 0x15f, -1, 1), rule(0x12e, 0x15d, -1, 2),
];

// Act II tombs.
pub(crate) const TOMB_A: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1c3, -1, 3), rule(0x19f, 0x1c1, -1, 0), rule(0x1a1, 0x1c2, -1, 1), rule(0x19e, 0x1c0, -1, 2),
];
pub(crate) const TOMB_B: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1df, -1, 3), rule(0x19f, 0x1dd, -1, 0), rule(0x1a1, 0x1de, -1, 1), rule(0x19e, 0x1dc, -1, 2),
];
pub(crate) const TOMB_AB: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1db, -1, 3), rule(0x19f, 0x1d9, -1, 0), rule(0x1a1, 0x1da, -1, 1), rule(0x19e, 0x1d8, -1, 2),
];
pub(crate) const TOMB_C: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1d3, -1, 3), rule(0x19f, 0x1d1, -1, 0), rule(0x1a1, 0x1d2, -1, 1), rule(0x19e, 0x1d0, -1, 2),
];
pub(crate) const TOMB_D: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1cb, -1, 3), rule(0x19f, 0x1c9, -1, 0), rule(0x1a1, 0x1ca, -1, 1), rule(0x19e, 0x1c8, -1, 2),
];
pub(crate) const TOMB_E: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1c7, -1, 3), rule(0x19f, 0x1c5, -1, 0), rule(0x1a1, 0x1c6, -1, 1), rule(0x19e, 0x1c4, -1, 2),
];
pub(crate) const TOMB_F: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1cf, -1, 3), rule(0x19f, 0x1cd, -1, 0), rule(0x1a1, 0x1ce, -1, 1), rule(0x19e, 0x1cc, -1, 2),
];
pub(crate) const TOMB_G: [ReplaceRule; 4] = [
    rule(0x1a5, 0x1d7, -1, 3), rule(0x19f, 0x1d5, -1, 0), rule(0x1a1, 0x1d6, -1, 1), rule(0x19e, 0x1d4, -1, 2),
];

// Act II Maggot Lair.
pub(crate) const LAIR_B: [ReplaceRule; 4] = [
    rule(0x1e9, 0x1f4, -1, 3), rule(0x1e3, 0x1f2, -1, 0), rule(0x1e5, 0x1f3, -1, 1), rule(0x1e2, 0x1f1, -1, 2),
];
pub(crate) const LAIR_A: [ReplaceRule; 4] = [
    rule(0x1e9, 0x1f8, -1, 3), rule(0x1e3, 0x1f6, -1, 0), rule(0x1e5, 0x1f7, -1, 1), rule(0x1e2, 0x1f5, -1, 2),
];
pub(crate) const LAIR_40_UPPER: ReplaceRule = rule(0x1e2, 0x1f9, -1, 2);
pub(crate) const LAIR_40_ENTRY: ReplaceRule = rule(0x1e5, 0x1fd, -1, 1);

// Act II Arcane Sanctuary.
pub(crate) const ARCANE_SUMMONER: [ReplaceRule; 4] = [
    rule(0x205, 0x210, -1, 3), rule(0x1ff, 0x20e, -1, 0), rule(0x201, 0x20f, -1, 1), rule(0x1fe, 0x20d, -1, 2),
];

// Act III dungeons.
pub(crate) const ACT3_DUNGEON_1: [ReplaceRule; 4] = [
    rule(0x2a0, 0x2ba, -1, 3), rule(0x29a, 0x2b8, -1, 0), rule(0x29c, 0x2b9, -1, 1), rule(0x299, 0x2b7, -1, 2),
];
pub(crate) const ACT3_DUNGEON_2: [ReplaceRule; 4] = [
    rule(0x2a0, 0x2be, -1, 3), rule(0x29a, 0x2bc, -1, 0), rule(0x29c, 0x2bd, -1, 1), rule(0x299, 0x2bb, -1, 2),
];

// Act III sewers.
pub(crate) const ACT3_SEWERS_1: [ReplaceRule; 4] = [
    rule(0x2c8, 0x2e6, -1, 3), rule(0x2c2, 0x2e4, -1, 0), rule(0x2c4, 0x2e5, -1, 1), rule(0x2c1, 0x2e3, -1, 2),
];
pub(crate) const ACT3_SEWERS_2: [ReplaceRule; 4] = [
    rule(0x2c8, 0x2ea, -1, 3), rule(0x2c2, 0x2e8, -1, 0), rule(0x2c4, 0x2e9, -1, 1), rule(0x2c1, 0x2e7, -1, 2),
];

// Act III Durance of Hate.
pub(crate) const DURANCE_ENTRY: [ReplaceRule; 4] = [
    rule(0x2f9, 0x313, -1, 3), rule(0x2f3, 0x311, -1, 0), rule(0x2f5, 0x312, -1, 1), rule(0x2f2, 0x310, -1, 2),
];
pub(crate) const DURANCE_WAYPOINT: [ReplaceRule; 4] = [
    rule(0x2f9, 0x31b, -1, 3), rule(0x2f3, 0x319, -1, 0), rule(0x2f5, 0x31a, -1, 1), rule(0x2f2, 0x318, -1, 2),
];
pub(crate) const DURANCE_EXIT: [ReplaceRule; 4] = [
    rule(0x2f9, 0x317, -1, 3), rule(0x2f3, 0x315, -1, 0), rule(0x2f5, 0x316, -1, 1), rule(0x2f2, 0x314, -1, 2),
];

// Act IV River of Flame.
pub(crate) const RIVER_OF_FLAMES: [ReplaceRule; 2] = [
    rule(0x345, 0x355, -1, 2), rule(0x346, 0x356, -1, 0),
];

// Act V temples.
pub(crate) const ACT5_TEMPLE_A: [ReplaceRule; 3] = [
    rule(0x412, 0x416, -1, 1), rule(0x413, 0x417, -1, 0), rule(0x415, 0x418, -1, 3),
];
pub(crate) const ACT5_TEMPLE_B: [ReplaceRule; 4] = [
    rule(0x412, 0x419, -1, 1), rule(0x413, 0x41a, -1, 0), rule(0x415, 0x41c, -1, 3), rule(0x414, 0x41b, -1, 2),
];

// Act V Worldstone Keep.
pub(crate) const WORLDSTONE_NEXT: [ReplaceRule; 4] = [
    rule(0x42a, 0x436, -1, 3), rule(0x424, 0x438, -1, 0), rule(0x426, 0x437, -1, 1), rule(0x423, 0x439, -1, 2),
];
pub(crate) const WORLDSTONE_WAYPOINT: [ReplaceRule; 4] = [
    rule(0x42a, 0x43a, -1, 3), rule(0x424, 0x43c, -1, 0), rule(0x426, 0x43b, -1, 1), rule(0x423, 0x43d, -1, 2),
];

// Act V ice caves.
pub(crate) const ICECAVES_1: [ReplaceRule; 4] = [
    rule(0x3f2, 0x3fd, -1, 3), rule(0x3ec, 0x3fb, -1, 0), rule(0x3ee, 0x3fc, -1, 1), rule(0x3eb, 0x3fa, -1, 2),
];
pub(crate) const ICECAVES_2: [ReplaceRule; 4] = [
    rule(0x3f2, 0x401, -1, 3), rule(0x3ec, 0x3ff, -1, 0), rule(0x3ee, 0x400, -1, 1), rule(0x3eb, 0x3fe, -1, 2),
];
pub(crate) const ICECAVES_3: [ReplaceRule; 4] = [
    rule(0x3f2, 0x405, -1, 3), rule(0x3ec, 0x403, -1, 0), rule(0x3ee, 0x404, -1, 1), rule(0x3eb, 0x402, -1, 2),
];
pub(crate) const ICECAVES_4: [ReplaceRule; 4] = [
    rule(0x3f2, 0x409, -1, 3), rule(0x3ec, 0x407, -1, 0), rule(0x3ee, 0x408, -1, 1), rule(0x3eb, 0x406, -1, 2),
];
pub(crate) const ICECAVES_5: [ReplaceRule; 4] = [
    rule(0x3f2, 0x40a, -1, 3), rule(0x3ec, 0x40c, -1, 0), rule(0x3ee, 0x40b, -1, 1), rule(0x3eb, 0x40d, -1, 2),
];

/// Tile identifiers, unit classes and placement offsets for preset spawns.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PresetTileType {
    pub(crate) main: u32,
    pub(crate) sub: u32,
    pub(crate) is_type_9: u32,
    pub(crate) unit_id: i32,
    pub(crate) unit_type: i32,
    pub(crate) offset: [i32; 2],
}

const PRESET_TYPE_INDEX: &[(i32, usize, usize)] = &[
    (0x1c, 0x00, 0x03), (0x1d, 0x00, 0x03), (0x1e, 0x00, 0x03), (0x1f, 0x00, 0x03),
    (0x1a, 0x04, 0x06), (0x1b, 0x04, 0x06),
    (0x20, 0x05, 0x09), (0x21, 0x05, 0x09),
    (0x22, 0x0a, 0x0b), (0x23, 0x0a, 0x0b), (0x24, 0x0a, 0x0b), (0x25, 0x0a, 0x0c),
    (0x33, 0x0d, 0x0e),
    (0x34, 0x0f, 0x12), (0x35, 0x0f, 0x12), (0x36, 0x0f, 0x12),
    (0x37, 0x13, 0x14), (0x38, 0x13, 0x14), (0x39, 0x13, 0x14), (0x3a, 0x13, 0x14),
    (0x3b, 0x13, 0x14), (0x3c, 0x13, 0x14), (0x3d, 0x13, 0x14),
    (0x42, 0x13, 0x14), (0x43, 0x13, 0x14), (0x44, 0x13, 0x14), (0x45, 0x13, 0x14),
    (0x46, 0x13, 0x14), (0x47, 0x13, 0x14), (0x48, 0x13, 0x14),
    (0x3e, 0x15, 0x16), (0x3f, 0x15, 0x16), (0x40, 0x15, 0x16),
    (0x6d, 0x17, 0x18),
    (0x6f, 0x18, 0x21), (0x70, 0x18, 0x21), (0x75, 0x18, 0x21),
];

const fn ptype(main: u32, sub: u32, is_type_9: u32, unit_id: i32, unit_type: i32, ox: i32, oy: i32) -> PresetTileType {
    PresetTileType { main, sub, is_type_9, unit_id, unit_type, offset: [ox, oy] }
}

const PRESET_TYPES: &[PresetTileType] = &[
    ptype(0x07, 0x00, 1, 0x0e, 2, 5, 0),
    ptype(0x07, 0x00, 0, 0x0d, 2, 0, 5),
    ptype(0x05, 0x00, 1, 0x10, 2, 0, 0),
    ptype(0x05, 0x00, 0, 0x0f, 2, 0, 0),
    ptype(0x06, 0x00, 1, 0x1b, 2, 5, -2),
    ptype(0x04, 0x00, 1, 0x18, 2, 1, 2),
    ptype(0x04, 0x00, 0, 0x17, 2, 0, 0),
    ptype(0x04, 0x03, 1, 0x19, 2, 1, 0),
    ptype(0x01, 0x02, 0, 0x3e, 2, 0, 3),
    ptype(0x01, 0x02, 1, 0x3f, 2, 3, 0),
    ptype(0x00, 0x00, 1, 0x10, 2, 0, 0),
    ptype(0x00, 0x00, 0, 0x40, 2, 0, 0),
    ptype(0x02, 0x00, 1, 0x2f, 2, 5, 0),
    ptype(0x00, 0x01, 1, 0x123, 2, 2, 0),
    ptype(0x00, 0x01, 0, 0x122, 2, 0, 2),
    ptype(0x05, 0x00, 1, 0x125, 2, 2, 0),
    ptype(0x04, 0x00, 0, 0x124, 2, 0, 2),
    ptype(0x00, 0x00, 1, 0x127, 2, 2, 0),
    ptype(0x00, 0x00, 0, 0x126, 2, 0, 2),
    ptype(0x02, 0x04, 1, 0x5c, 2, 1, 0),
    ptype(0x02, 0x01, 0, 0x5b, 2, 0, 2),
    ptype(0x00, 0x01, 1, 0xe5, 2, 0, 0),
    ptype(0x00, 0x01, 0, 0xe6, 2, 0, 0),
    ptype(0x03, 0x03, 0, 0x1c1, 2, -2, 4),
    ptype(0x02, 0x01, 0, 0x1b3, 1, 1, 2),
    ptype(0x02, 0x01, 1, 0x1b3, 1, 2, 1),
    ptype(0x02, 0x06, 0, 0x1b3, 1, 1, 1),
    ptype(0x02, 0x02, 0, 0x1b1, 1, 0, 1),
    ptype(0x02, 0x03, 1, 0x1b0, 1, 1, 0),
    ptype(0x1a, 0x00, 0, 0x1b2, 1, 0, 1),
    ptype(0x02, 0x04, 1, 0x20c, 1, 0, 0),
    ptype(0x02, 0x04, 0, 0x20d, 1, 0, 0),
    ptype(0x1d, 0x00, 1, 0x3c, 2, 2, 0),
    ptype(0x1d, 0x00, 0, 0x3c, 2, 0, 2),
];

/// Match the tile's main and sub indices and type-9 flag within the level's range.
pub(crate) fn find_preset_type(level_id: i32, raw_tile_flags: u32, is_type_9: bool) -> Option<PresetTileType> {
    let main = (raw_tile_flags >> 20) & 0x3f;
    let sub = (raw_tile_flags >> 8) & 0xff;
    let flag9 = u32::from(is_type_9);
    for &(lid, first, last) in PRESET_TYPE_INDEX {
        if lid == level_id {
            for entry in &PRESET_TYPES[first..=last] {
                if entry.main == main && entry.sub == sub && entry.is_type_9 == flag9 {
                    return Some(*entry);
                }
            }
        }
    }
    None
}
