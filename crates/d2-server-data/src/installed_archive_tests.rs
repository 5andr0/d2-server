use std::{env, path::PathBuf};

use crate::data_source::DataSource;
use d2_mpq::ArchiveSet;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_archive_overlay_matches_d2hero() {
    let root = PathBuf::from(
        env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA to the install directory"),
    );
    let mut reader = DataSource::open_legacy(&root, true).unwrap();
    let archive_set = ArchiveSet::open_dir(&root).unwrap();
    for (path, archive) in [
        (r"data\global\excel\levels.bin", "Patch_D2.mpq"),
        (r"data\global\excel\leveldefs.bin", "Patch_D2.mpq"),
        (r"data\global\excel\lvltypes.bin", "Patch_D2.mpq"),
        (r"data\global\excel\lvlprest.bin", "Patch_D2.mpq"),
        (r"data\global\excel\monstats.bin", "Patch_D2.mpq"),
        (r"data\global\excel\skills.bin", "Patch_D2.mpq"),
        (r"data\global\excel\objects.bin", "Patch_D2.mpq"),
        (r"data\global\excel\itemstatcost.txt", "Patch_D2.mpq"),
        (r"data\global\excel\itemtypes.txt", "Patch_D2.mpq"),
        (r"data\global\excel\weapons.txt", "Patch_D2.mpq"),
        (r"data\global\excel\armor.txt", "Patch_D2.mpq"),
        (r"data\global\excel\misc.txt", "Patch_D2.mpq"),
        (r"data\global\excel\skills.txt", "Patch_D2.mpq"),
        (r"data\global\excel\charstats.txt", "Patch_D2.mpq"),
        (r"data\global\excel\experience.txt", "Patch_D2.mpq"),
        (r"data\local\lng\eng\patchstring.tbl", "Patch_D2.mpq"),
        (r"data\local\lng\eng\expansionstring.tbl", "d2exp.mpq"),
        (r"data\local\lng\eng\string.tbl", "d2data.mpq"),
    ] {
        let current = reader.read(path).unwrap().expect(path);
        let reference = archive_set.read(path).unwrap().expect(path);
        assert!(current.archive.eq_ignore_ascii_case(archive), "{path}");
        assert!(current.archive.eq_ignore_ascii_case(&reference.0), "{path}");
        assert_eq!(current.bytes.len(), reference.1.len(), "{path}");
        assert!(current.bytes == reference.1, "byte mismatch for {path}");
    }
    let missing = r"data\global\excel\d2-server-fixture-nonexistent.bin";
    assert!(reader.read(missing).unwrap().is_none());
    assert!(archive_set.read(missing).unwrap().is_none());
}
