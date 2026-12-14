use std::{env, fs, process::Command};

use d2_save::save_header::{HEADER_LEN, MAGIC, VERSION, checksum};

#[test]
fn check_save_reads_header_and_rejects_bad_envelopes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("TestHero.d2s");
    let mut valid = vec![0; HEADER_LEN + 4];
    let len = u32::try_from(valid.len()).unwrap();
    valid[..4].copy_from_slice(&MAGIC);
    valid[4..8].copy_from_slice(&VERSION.to_le_bytes());
    valid[8..12].copy_from_slice(&len.to_le_bytes());
    valid[20..28].copy_from_slice(b"TestHero");
    valid[36] = 0x20;
    valid[40] = 1;
    valid[43] = 11;
    valid[0x78..0x88].copy_from_slice(&[
        0, 0, 0, 0, // Left.
        0x3e, 0x90, 0, 0, // Right with retained high bits.
        0xff, 0xff, 0x12, 0x34, // Swap-left with absent skill and a raw index.
        0x24, 0, 3, 0, // Swap-right with an item index.
    ]);
    let sum = checksum(&valid);
    valid[12..16].copy_from_slice(&sum.to_le_bytes());

    let check = |data: &[u8], options: &[&str]| {
        fs::write(&path, data).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_d2-server"))
            .arg("check-save")
            .args(options)
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), data);
        output
    };
    let summary = "version=96 bytes=339 name=\"TestHero\" class=1 level=11 status=0x20";
    let accepted = check(&valid, &[]);
    assert!(accepted.status.success(), "{accepted:?}");
    assert_eq!(String::from_utf8(accepted.stdout).unwrap().trim(), summary);

    let selected = check(&valid, &["--selected-skills"]);
    assert!(selected.status.success(), "{selected:?}");
    let selected = String::from_utf8(selected.stdout).unwrap();
    assert_eq!(
        selected.lines().collect::<Vec<_>>(),
        [
            summary,
            "selection=left skill_word=0x0000 skill_id=0 item_index=0",
            "selection=right skill_word=0x903e skill_id=62 item_index=0",
            "selection=swap-left skill_word=0xffff skill_id=- item_index=13330",
            "selection=swap-right skill_word=0x0024 skill_id=36 item_index=3",
        ],
    );

    for (index, message) in [
        (0, "invalid legacy character signature"),
        (4, "expected save version 96"),
        (8, "header declares"),
        (HEADER_LEN, "save checksum"),
    ] {
        let mut corrupt = valid.clone();
        corrupt[index] ^= 1;
        let rejected = check(&corrupt, &[]);
        assert!(!rejected.status.success());
        assert!(String::from_utf8(rejected.stderr).unwrap().contains(message));
    }
    let truncated = check(&valid[..16], &[]);
    assert!(!truncated.status.success());
    assert!(
        String::from_utf8(truncated.stderr)
            .unwrap()
            .contains("truncated legacy character header")
    );
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn check_save_inspects_installed_saved_stat_projection() {
    let data_dir = env::var_os("D2_SERVER_TEST_DATA")
        .expect("set D2_SERVER_TEST_DATA to the install directory");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("TestStats.d2s");
    let mut save = vec![0; 765];
    save[..4].copy_from_slice(&MAGIC);
    save[4..8].copy_from_slice(&VERSION.to_le_bytes());
    save[20..29].copy_from_slice(b"TestStats");
    save[0x24] = 0x20;
    save[0x2b] = 29;
    save.extend_from_slice(b"gf");
    // The stat stream uses 10 bits for ID 0 and 7 bits for ID 12.
    // This stream sets ID 0 to 41 then 0, sets ID 12 to 37, and ends with ID 511.
    save.extend_from_slice(&[0x00, 0x52, 0x00, 0x00, 0x00, 0x83, 0xd2, 0x7f]);
    save.extend_from_slice(b"if");
    let len = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
    fs::write(&path, &save).unwrap();

    let examined = Command::new(env!("CARGO_BIN_EXE_d2-server"))
        .args(["check-save", "--saved-stats", "--data-dir"])
        .arg(data_dir)
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        examined.status.success(),
        "{}",
        String::from_utf8_lossy(&examined.stderr)
    );
    assert_eq!(
        String::from_utf8(examined.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "base\tid=12\tlayer=0\traw=0x00000025",
            "changed\tid=0\tlayer=0\traw=0x00000000",
            "changed\tid=12\tlayer=0\traw=0x00000025",
        ],
    );
    assert_eq!(fs::read(path).unwrap(), save);
}
