//! Placement arms the quest timers. The single-player host checks them on frames
//! divisible by 20 and flushes each resulting packet alone.
//!
//! Clearing the Den starts a delay of eight passes. Completion fires on pass nine,
//! at least 161 frames after placement and after the idle 0x96 at frame 100.
//! The owner has just completed the quest with a reward pending, so the update
//! is `5d 01 00 05 00 00` (quest 1, state 5, flags clear, no monsters left).
//!
//! In Classic, the second pass after the prepared Diablo kill checks the 90-second
//! timeout. Each player gets 0x50 with message type 0x17. The host zeroes the
//! twelve unused bytes.

use super::{
    egress_frames_idle::{
        CHARACTER, IDLE_POSITION, PLACEMENT, STAT_COST, join_node, with_full_vitals,
    },
    *,
};

const DEN_COMPLETION: [u8; 6] = [0x5d, 0x01, 0x00, 0x05, 0x00, 0x00];
const TERRORS_END_SPECIAL: [u8; 15] = [0x50, 0x17, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

#[derive(Clone, Copy, Debug)]
enum Fixture {
    DenCleared,
    /// Elapsed milliseconds since the kill stamp at placement: just above 90000 leaves the
    /// longest margin before the unmodelled 95000 ms leave.
    DiabloKilled,
}

#[test]
fn quest_timers_fire_den_completion_and_terrors_end_notice() {
    let data = authored_vitals_archives_with_stat_cost(Some(STAT_COST));
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("quests.d2s");
    let mut classic = CHARACTER.realm_save(1);
    classic.truncate(classic.len() - b"jfkf\0".len());
    classic[36] &= !0x20;
    let baseline = with_full_vitals(classic);
    fs::write(&input, &baseline).unwrap();
    let expected_join = join_node();

    for fixture in [Fixture::DenCleared, Fixture::DiabloKilled] {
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
            match fixture {
                Fixture::DenCleared => command.arg("--prepared-den-cleared"),
                Fixture::DiabloKilled => command.args(["--prepared-diablo-killed", "90001"]),
            };
            let (host, address) = Host::spawn(command);
            let mut peer = connect(address, huffman);
            send_character_logon(&mut peer, CHARACTER.name, CHARACTER.class_id);
            expect_classic_ready(&mut peer, false);
            send_join_act(&mut peer);
            assert_character_bootstrap_with_portal_flags(&mut peer, CHARACTER, 1, &[], 0);
            let mut placement = [0; PLACEMENT.len()];
            peer.read_exact(&mut placement).unwrap();
            assert_eq!(placement, PLACEMENT);
            let mut observed = vec![0; expected_join.len()];
            peer.read_exact(&mut observed).unwrap();
            assert_eq!(observed, expected_join, "{fixture:?} huffman {huffman}");
            expect_character_pong(&mut peer);

            let before = peer.frames();
            match fixture {
                Fixture::DenCleared => {
                    let mut idle = [0; IDLE_POSITION.len()];
                    read_scheduled(&mut peer, &mut idle, 100);
                    assert_eq!(idle, IDLE_POSITION, "huffman {huffman}");
                    // Nine 20-frame passes after placement: at least frame 161.
                    let mut quest = [0; DEN_COMPLETION.len()];
                    read_scheduled(&mut peer, &mut quest, 80);
                    assert_eq!(quest, DEN_COMPLETION, "huffman {huffman}");
                    assert_eq!(peer.frames() - before, 2 * usize::from(huffman));
                }
                Fixture::DiabloKilled => {
                    let mut quest = [0; TERRORS_END_SPECIAL.len()];
                    read_scheduled(&mut peer, &mut quest, 40);
                    assert_eq!(quest, TERRORS_END_SPECIAL, "huffman {huffman}");
                    assert_eq!(peer.frames() - before, usize::from(huffman));
                }
            }

            let mut leave = ADMISSION_PING.to_vec();
            leave.extend(ClientMessage::EndGame(c2s::EndGame {}).encode());
            peer.write_all(&leave).unwrap();
            let expected_leave = [
                &[0xb0][..],
                &ServerMessage::Motion(ServerMotion::Pong { module: 0 }).encode(),
                &[0x05, 0x06],
            ]
            .concat();
            let mut observed = vec![0; expected_leave.len()];
            peer.read_exact(&mut observed).unwrap();
            assert_eq!(observed, expected_leave, "{fixture:?} huffman {huffman}");
            assert_eq!(peer.read(&mut [0]).unwrap(), 0);
            assert_eq!(peer.dropped_frames(), 0);
            host.finish();
            assert_eq!(fs::read(&input).unwrap(), baseline);
        }
    }
}
