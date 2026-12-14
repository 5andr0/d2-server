use std::{
    io::Read,
    time::{SystemTime, UNIX_EPOCH},
};

use d2_save::{save_header::{SaveHeader, checksum}, save_sections::{CharStat, CountedCharacterSections, STATS_OFFSET}};

#[path = "make_save_file_rules.rs"]
mod make_save_file_rules;

pub(crate) const STAT_COST: &[u8] = b"ID\tStat\tCSvBits\tCSvParam\tSaved\tCSvSigned\tSave Bits\tSave Add\tSave Param Bits\tSend Bits\tSend Param Bits\tSigned\tValShift\tfMin\tfCallback\top\top stat1\top stat2\top stat3\n\
    13\texperience\t32\t0\t1\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t\t\t\n\
    172\talignment\t0\t0\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\t0\t\t\t\n";

pub(crate) const TOTAL: u32 = 65_535;
const ZERO_STATS: &[u8; 9] = b"gf\x0d\x00\x00\x00\x00\xfe\x03";
const EARNED_STATS: &[u8; 9] = b"gf\x0d\xfe\xff\x01\x00\xfe\x03";

pub(crate) struct WirePacket {
    pub(crate) decoded: &'static [u8],
    huffman_block: &'static [u8],
}

impl WirePacket {
    #[track_caller]
    pub(crate) fn expect(&self, wire: &mut impl Read, huffman: bool) {
        let expected = if huffman {
            self.huffman_block
        } else {
            self.decoded
        };
        let mut actual = vec![0; expected.len()];
        wire.read_exact(&mut actual).unwrap_or_else(|error| {
            panic!("reading {:02x?} (Huffman={huffman}): {error}", self.decoded)
        });
        assert_eq!(
            actual, expected,
            "packet {:02x?} (Huffman={huffman})",
            self.decoded
        );
    }
}

// The Huffman literals include the one-byte total length of each fresh block.
pub(crate) const LOAD_COMPLETE: WirePacket = WirePacket {
    decoded: &[0x04],
    huffman_block: &[0x02, 0x40],
};
pub(crate) const EXPERIENCE: WirePacket = WirePacket {
    decoded: &[0x1c, 0xff, 0xff, 0x00, 0x00],
    huffman_block: &[0x04, 0x0d, 0xdb, 0x6f],
};
pub(crate) const TERMINATED: WirePacket = WirePacket {
    decoded: &[0xb0],
    huffman_block: &[0x03, 0x20, 0x80],
};
pub(crate) const EXIT: WirePacket = WirePacket {
    decoded: &[0x06],
    huffman_block: &[0x02, 0x42],
};

/// The eclipsed act starts at cycle 3, tick 61 with rate 4 and saved base 15.
/// At tick 128 the base first drifts by more than 16, queuing 0x53 after 67 frames.
#[track_caller]
#[allow(dead_code)]
pub(crate) fn expect_base_drift(wire: &mut impl Read, huffman: bool) {
    const DRIFT: [u8; 10] = [0x53, 3, 0, 0, 0, 0x80, 0, 0, 0, 1];
    let expected = if huffman {
        d2_gs::d2gs_compression::Codebook::default()
            .deflate_frame(&DRIFT)
            .unwrap()
    } else {
        DRIFT.to_vec()
    };
    let mut actual = vec![0; expected.len()];
    wire.read_exact(&mut actual)
        .unwrap_or_else(|error| panic!("reading base drift 0x53 (Huffman={huffman}): {error}"));
    assert_eq!(actual, expected, "base drift 0x53 (Huffman={huffman})");
}

pub(crate) fn with_zero_experience(mut source: Vec<u8>) -> Vec<u8> {
    let empty = STATS_OFFSET..STATS_OFFSET + 4;
    assert_eq!(&source[empty.clone()], b"gf\xff\x01");
    source.splice(empty, ZERO_STATS.iter().copied());
    let length = u32::try_from(source.len()).unwrap();
    source[8..12].copy_from_slice(&length.to_le_bytes());
    // The local snapshot must replace the saved time and preserve the adjacent word.
    source[0x30..0x38].copy_from_slice(&[0x11, 0, 0, 0, 0x78, 0x56, 0x34, 0x12]);
    let seal = checksum(&source);
    source[12..16].copy_from_slice(&seal.to_le_bytes());
    source
}

pub(crate) fn assert_snapshot(
    written: &[u8],
    original: &[u8],
    before: SystemTime,
    after: SystemTime,
) {
    let stats_range = STATS_OFFSET..STATS_OFFSET + ZERO_STATS.len();
    assert_eq!(&original[stats_range.clone()], ZERO_STATS);
    assert_eq!(&written[stats_range.clone()], EARNED_STATS);
    let parsed =
        CountedCharacterSections::parse(written, |id| (id == 13).then_some((32, 0))).unwrap();
    assert_eq!(
        parsed.stats,
        [CharStat {
            id: 13,
            param: 0,
            value: TOTAL
        }]
    );

    let stamp = u32::from_le_bytes(written[0x30..0x34].try_into().unwrap());
    let before = before.duration_since(UNIX_EPOCH).unwrap().as_secs();
    let after = after.duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert!(
        (before..=after).contains(&u64::from(stamp)),
        "saved timestamp {stamp} outside {before}..={after}"
    );
    let mut expected = original.to_vec();
    expected[stats_range].copy_from_slice(EARNED_STATS);
    expected[0x30..0x34].copy_from_slice(&stamp.to_le_bytes());
    // The fixture's stat list holds only experience, so the live level is 0.
    make_save_file_rules::apply_make_save_file_rules(
        &mut expected,
        make_save_file_rules::LiveHeader::normal(0),
    );
    let seal = checksum(&expected);
    expected[12..16].copy_from_slice(&seal.to_le_bytes());
    assert_eq!(
        SaveHeader::parse(written).unwrap(),
        SaveHeader::parse(&expected).unwrap()
    );
    assert_eq!(written.len(), expected.len());
    for (offset, (&actual, &expected)) in written.iter().zip(&expected).enumerate() {
        assert_eq!(actual, expected, "unexpected file byte at {offset:#06x}");
    }
}

pub(crate) fn expect_shutdown_broadcast(wire: &mut impl Read) {
    let mut tail = [0];
    wire.read_exact(&mut tail).unwrap();
    assert_eq!(tail, [0xb0], "final raw host broadcast");
    assert_eq!(wire.read(&mut tail).unwrap(), 0, "data after host shutdown");
}
