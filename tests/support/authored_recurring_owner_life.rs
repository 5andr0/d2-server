use super::*;

#[path = "recurring_owner_life_fixture.rs"]
mod fixture;

use fixture::{
    FIRST_DELAY, FRACTION_GAIN, FRACTION_MAX, FRACTIONAL, LIFE_7, LIFE_8, PERIOD, START_LIFE,
    WHOLE_GAIN, WHOLE_MAX, with_life_stats,
};

const CHARACTER: CharacterFixture = CharacterFixture {
    name: "LifeRecurrence",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};
const PLACEMENT: [u8; 39] = [
    0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I seeds.
    0x53, 3, 0, 0, 0, 61, 0, 0, 0, 1, // Timer and eclipse.
    0x07, 19, 0, 29, 0, 1, // Complete singleton room.
    0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1, // Owner placement.
];

#[test]
fn scalar_executable_prepared_recurring_owner_life_publishes_exact_owner_packets() {
    let data = authored_vitals_archives();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("life.d2s");
    let mut classic = CHARACTER.realm_save(1);
    assert!(classic.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    classic.truncate(classic.len() - b"jfkf\0".len());
    classic[36] &= !0x20;

    // The accepted-frame observer covers both layouts over both transports.
    // The CLI test uses one case per layout.
    for (huffman, max, gain, packets) in [
        (false, WHOLE_MAX, WHOLE_GAIN, &[LIFE_7, LIFE_8][..]),
        (true, FRACTION_MAX, FRACTION_GAIN, &[FRACTIONAL][..]),
    ] {
        let baseline = with_life_stats(classic.clone(), START_LIFE, max);
        fs::write(&input, &baseline).unwrap();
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
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args(["--prepared-neighborhood", "single-room"])
            .arg("--prepared-owner-life-recurrence")
            .arg(FIRST_DELAY.to_string())
            .arg(PERIOD.to_string())
            .arg(gain.to_string());
        let (host, address) = Host::spawn(command);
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
        assert_eq!(
            receive(&mut peer),
            ServerMessage::LoadComplete(s2c::LoadComplete {})
        );
        assert_eq!(peer.frames() - bootstrap, usize::from(huffman));
        for &expected in packets {
            let before = peer.frames();
            let mut observed = vec![0; expected.len()];
            peer.read_exact(&mut observed).unwrap();
            assert_eq!(observed, expected);
            assert_eq!(peer.frames() - before, usize::from(huffman));
        }

        expect_character_pong(&mut peer);
        leave_character(&mut peer);
        assert_eq!(peer.dropped_frames(), 0);
        host.finish();
        assert_eq!(fs::read(&input).unwrap(), baseline);
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}
