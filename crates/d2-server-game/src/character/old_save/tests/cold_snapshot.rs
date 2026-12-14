use std::fs;

use super::*;
use crate::data_source::{DataKind, DataRoot, check_save_layout, save_layout_path};
use d2_save::save_header::SaveHeader;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_old_save_publishes_and_cold_loads_only_as_legacy() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("Oldtimer.d2s");
    let output = dir.path().join("snapshot.d2s");
    let marker = save_layout_path(&output);
    let published = {
        let mut f = fixture();
        let base = f.character.empty_save("Oldtimer", 1, false).unwrap();
        let old = version_109(&base, &f.old, &[compact_potion()]);
        fs::write(&input, &old).unwrap();
        let (_, mut host) =
            CharacterAdmission::open_with_snapshot(&input, &output, 7, 9, &mut f.archives).unwrap();
        assert!(!matches!(host.load().unwrap(), ApplicationLoad::Refused(_)));
        assert!(!output.exists());
        host.save().unwrap();
        assert_eq!(fs::read(&input).unwrap(), old);
        assert!(!marker.try_exists().unwrap());

        let bytes = fs::read(&output).unwrap();
        let header = SaveHeader::parse(&bytes).unwrap();
        assert_eq!(header.name, b"Oldtimer");
        assert_eq!(header.status & 0x20, 0);
        assert_eq!(&bytes[4..8], &CURRENT_VERSION.to_le_bytes());
        let items = player_items(&bytes, &f);
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].code, items[0].mode), (*b"hp1 ", 2));
        bytes
    };

    // The layout refusal must precede any attempt to open the missing archives.
    let args = [
        "--data".into(), "d2r".into(),
        "--data-dir".into(), dir.path().join("missing").into_os_string(),
        "--game-hash".into(), "7".into(),
        "--game-token".into(), "9".into(),
        "--save".into(), output.as_os_str().to_owned(),
    ];
    let error = crate::serve::serve_application("serve-character", args.into_iter()).unwrap_err();
    let mismatch = check_save_layout(&output, DataKind::D2r).unwrap_err();
    assert_eq!(error.to_string(), mismatch.to_string());
    assert_eq!(fs::read(&output).unwrap(), published);
    assert!(!marker.try_exists().unwrap());

    let path = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let root = DataRoot::new(DataKind::Legacy, path);
    check_save_layout(&output, root.kind).unwrap();
    let mut archives = root.open(true).unwrap();
    let (_, mut cold) = CharacterAdmission::open(&output, 7, 9, &mut archives).unwrap();
    assert!(!matches!(cold.load().unwrap(), ApplicationLoad::Refused(_)));
    assert_eq!(cold.slot.save.bytes, published);
    assert_eq!(fs::read(&output).unwrap(), published);
}
