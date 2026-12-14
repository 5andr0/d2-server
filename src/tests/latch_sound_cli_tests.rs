use super::{PAIRED_ACTOR_ARGS, assert_error};

#[test]
fn prepared_latch_sound_cli_requires_one_authored_latch_and_checks_bounds() {
    let mode = "serve-character";
    let [peer, room, partition, _] = PAIRED_ACTOR_ARGS;
    let latch = "--prepared-latch 88 117 287454020 4660 32 0";
    let sound = "--prepared-latch-sound 1 4660";
    assert_error(
        mode,
        &["--prepared-latch-sound"],
        r#"missing value for "--prepared-latch-sound""#,
    );
    for (invalid, field) in [
        ("--prepared-latch-sound 0 4660", "AFTER_FRAMES"),
        (
            "--prepared-latch-sound 18446744073709551616 4660",
            "AFTER_FRAMES",
        ),
        ("--prepared-latch-sound 1", "SOUND_ID"),
        ("--prepared-latch-sound 1 -1", "SOUND_ID"),
        ("--prepared-latch-sound 1 65536", "SOUND_ID"),
    ] {
        assert_error(
            mode,
            &[invalid],
            &format!("--prepared-latch-sound requires a valid {field}"),
        );
    }
    assert_error(
        mode,
        &[peer, room, partition, sound],
        "--prepared-latch-sound requires --prepared-latch",
    );
    assert_error(
        mode,
        &[peer, room, partition, latch, sound, sound],
        "--prepared-latch-sound may only be specified once",
    );
    assert_error(
        "serve-counter",
        &[sound],
        r#"invalid serve-counter option "--prepared-latch-sound""#,
    );
    // Omit the hash so successful parsing always stops before archive I/O.
    for sound in [
        "",
        "--prepared-latch-sound 1 0",
        "--prepared-latch-sound 18446744073709551615 65535",
    ] {
        assert_error(
            mode,
            &[peer, room, partition, latch, sound],
            "serve-character requires --game-hash N",
        );
    }
}
