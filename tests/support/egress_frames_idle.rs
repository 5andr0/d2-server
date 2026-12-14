//! Frame and flush order for `serve-character --egress-frames`.
//!
//! After the second changed-stat pass and before act load, 0x95 primes life, mana
//! and stamina (15 bits each) with zero coordinates and deltas. The join sends
//! restored stats as raw 8.8 values, then the bit-21 refresh (0x48, type and action
//! zero, GUID and four zero bytes). Entering state 4 queues 0x04, another 0x48,
//! 0x5B (36 bytes, empty guild), score 0, party 0xFFFF and a 0x5A join message
//! (type 2, color 4, character name and empty account). The join shares the last
//! load node, so it adds no separate send.
//!
//! Every 20 room ticks the host checks vitals. It skips four unchanged readings,
//! then sends the move from (0, 0) to (99, 145) as 0x96. Stamina takes 15 bits,
//! each coordinate 16 bits and each delta from the zero starting point one byte.

use super::*;

use d2_save::{save_header::checksum, save_sections::{CharStat, STATS_OFFSET, encode_stats}};

pub(super) const CHARACTER: CharacterFixture = CharacterFixture {
    name: "EgressIdle",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};
pub(super) const PLACEMENT: [u8; 39] = [
    0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I seeds.
    // At the normal rate, cycle 3 stays in phase and the base drifts by at most 16.
    0x53, 3, 0, 0, 0, 61, 0, 0, 0, 0,
    0x07, 19, 0, 29, 0, 1, // Complete singleton room.
    0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1, // Owner placement.
];
pub(super) const STAT_COST: &[u8] = b"ID\tStat\tSaved\tSave Bits\tCSvBits\tCSvParam\tCSvSigned\tValShift\tSend Bits\tSend Param Bits\tSigned\top\tfMin\tfCallback\n\
    6\thitpoints\t1\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
    7\tmaxhp\t1\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
    8\tmana\t1\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
    9\tmaxmana\t1\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
    10\tstamina\t1\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
    11\tmaxstamina\t1\t0\t21\t0\t0\t8\t0\t0\t0\t0\t0\t0\n\
    172\talignment\t0\t0\t0\t0\t0\t0\t2\t0\t0\t0\t0\t0\n";
const LIFE: u32 = 50 << 8;
const MANA: u32 = 20 << 8;
const STAMINA: u32 = 23 << 8;

/// Full life, mana and stamina leave nothing to regenerate.
pub(super) fn with_full_vitals(mut save: Vec<u8>) -> Vec<u8> {
    let stats = [
        (7, LIFE),
        (9, MANA),
        (11, STAMINA),
        (6, LIFE),
        (8, MANA),
        (10, STAMINA),
    ]
    .map(|(id, value)| CharStat {
        id,
        param: 0,
        value,
    });
    let encoded = encode_stats(&stats, |id| (6..=11).contains(&id).then_some((21, 0))).unwrap();
    let empty = STATS_OFFSET..STATS_OFFSET + 4;
    assert_eq!(&save[empty.clone()], b"gf\xff\x01");
    save.splice(empty, encoded);
    let len = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&len.to_le_bytes());
    let seal = checksum(&save);
    save[12..16].copy_from_slice(&seal.to_le_bytes());
    save
}

pub(super) fn join_node() -> Vec<u8> {
    let name = |text: &str| {
        let mut field = [0u8; 16];
        field[..text.len()].copy_from_slice(text.as_bytes());
        field
    };
    let guid = 1u32.to_le_bytes();
    let refresh = [&[0x48, 0, 0][..], &guid, &[0; 4]].concat();
    let mut node = Vec::new();
    // Changed restored maxima: 0x3200, 0x1400, 0x1700.
    node.extend_from_slice(&[0x1e, 0x07, 0x00, 0x32]);
    node.extend_from_slice(&[0x1e, 0x09, 0x00, 0x14]);
    node.extend_from_slice(&[0x1e, 0x0b, 0x00, 0x17]);
    node.extend_from_slice(&refresh);
    node.push(0x04);
    node.extend_from_slice(&refresh);
    node.extend_from_slice(&[0x5b, 0x24, 0x00]);
    node.extend_from_slice(&guid);
    node.push(CHARACTER.class_id);
    node.extend_from_slice(&name(CHARACTER.name));
    // 0x5B carries the restored level stat (12), which is zero when absent from the saved stats.
    node.extend_from_slice(&[0, 0, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]);
    node.push(0x65);
    node.extend_from_slice(&guid);
    node.extend_from_slice(&[0, 0]);
    node.push(0x8d);
    node.extend_from_slice(&guid);
    node.extend_from_slice(&[0xff, 0xff]);
    node.extend_from_slice(&[0x5a, 0x02, 0x04, 0, 0, 0, 0, 0]);
    node.extend_from_slice(&name(CHARACTER.name));
    node.extend_from_slice(&[0; 16]);
    node
}

/// Priming: life 50, mana 20, stamina 23, x 0, y 0, deltas 0.
const PRIMING: [u8; 13] = [0x95, 0x32, 0x00, 0x0a, 0xc0, 0x05, 0, 0, 0, 0, 0, 0, 0];
/// Changed restored maxima, as each load pass sends them.
const STATS: [u8; 12] = [0x1e, 0x07, 0x00, 0x32, 0x1e, 0x09, 0x00, 0x14, 0x1e, 0x0b, 0x00, 0x17];

/// Stamina 23, x 99, y 145, deltas 99 and 145.
pub(super) const IDLE_POSITION: [u8; 9] = [0x96, 0x17, 0x80, 0x31, 0x80, 0x48, 0x80, 0xb1, 0x48];

#[test]
fn scalar_character_egress_frames_emit_the_join_node_and_idle_vitals() {
    // The ItemStatCost `Saved` column identifies restored stats to report as changed.
    let data = authored_vitals_archives_with_stat_cost(Some(STAT_COST));
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("egress.d2s");
    let mut classic = CHARACTER.realm_save(1);
    assert!(classic.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    classic.truncate(classic.len() - b"jfkf\0".len());
    classic[36] &= !0x20;
    let baseline = with_full_vitals(classic);
    fs::write(&input, &baseline).unwrap();
    let expected_join = join_node();
    assert_eq!(expected_join[expected_join.len() - 40..][..3], [0x5a, 2, 4]);

    for huffman in [false, true] {
        let mut command = Host::character_command(data.path(), &input, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "0"])
            .args(["--prepared-neighborhood", "single-room"]);
        let (host, address) = Host::spawn(command);
        // The bootstrap assertion reads both load passes and the priming from this expectation.
        let load = egress_load::expected().expect("egress is the serve-character default");
        assert_eq!(load.stats(), STATS);
        assert_eq!(load.priming(), PRIMING);
        let mut peer = connect(address, huffman);
        send_character_logon(&mut peer, CHARACTER.name, CHARACTER.class_id);
        expect_classic_ready(&mut peer, false);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, CHARACTER, 1, &[], 0);
        let bootstrap = peer.frames();
        let mut placement = [0; PLACEMENT.len()];
        peer.read_exact(&mut placement).unwrap();
        assert_eq!(placement, PLACEMENT);
        assert_eq!(peer.frames(), bootstrap);

        let mut observed = vec![0; expected_join.len()];
        peer.read_exact(&mut observed).unwrap();
        assert_eq!(observed, expected_join, "huffman {huffman}");
        assert_eq!(peer.frames(), bootstrap);

        // A queued Pong is its own node on the next flush.
        let before = peer.frames();
        expect_character_pong(&mut peer);
        assert_eq!(peer.frames() - before, usize::from(huffman));

        // Five forced status updates (100 frames) later the position update goes out.
        let before = peer.frames();
        let mut idle = [0; IDLE_POSITION.len()];
        read_scheduled(&mut peer, &mut idle, 100);
        assert_eq!(idle, IDLE_POSITION, "huffman {huffman}");
        assert_eq!(peer.frames() - before, usize::from(huffman));

        // With a Pong pending at leave, 0xB0 goes out directly, followed by one
        // node holding the Pong and state commands 5 and 6.
        let mut leave = ADMISSION_PING.to_vec();
        leave.extend(ClientMessage::EndGame(c2s::EndGame {}).encode());
        peer.write_all(&leave).unwrap();
        let before = peer.frames();
        let expected_leave = [
            &[0xb0][..],
            &ServerMessage::Motion(ServerMotion::Pong { module: 0 }).encode(),
            &[0x05, 0x06],
        ]
        .concat();
        let mut observed = vec![0; expected_leave.len()];
        peer.read_exact(&mut observed).unwrap();
        assert_eq!(observed, expected_leave, "huffman {huffman}");
        assert_eq!(peer.frames() - before, 2 * usize::from(huffman));
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert_eq!(peer.dropped_frames(), 0);
        host.finish();
        assert_eq!(fs::read(&input).unwrap(), baseline);
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}
