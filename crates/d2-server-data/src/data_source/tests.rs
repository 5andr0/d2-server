use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

use super::*;

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        loop {
            let number = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "d2-server-data-source-{}-{number}",
                std::process::id(),
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create {}: {error}", path.display()),
            }
        }
    }

    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn write_archive(&self, name: &str, members: &[(&str, &[u8])]) {
        let mut archive = MpqArchive::create(self.0.join(name), CreateOptions::default()).unwrap();
        for (member, bytes) in members {
            archive
                .add_file_from_bytes(member, bytes, AddFileOptions::default())
                .unwrap();
        }
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A small tree in the loose-file layout with mixed-case names on disk.
fn loose_tree() -> TestDirectory {
    let root = TestDirectory::new();
    root.write("data/global/excel/Levels.txt", b"Name\tId\nAct 1 - Town\t1\n");
    root.write("data/global/excel/Colors.txt", b"Transform Color\tCode\nWhite\twhit\n");
    root.write("data/global/excel/armor.txt", b"name\tcode\n");
    root.write("data/global/tiles/ACT1/Town/townN1.ds1", b"ds1 bytes");
    root.write("data/global/animdata.d2", b"anim");
    root.write("data/global/dataversionbuild.txt", b"93847\r\n");
    root
}

#[test]
fn data_kind_names_round_trip() {
    for kind in [DataKind::Legacy, DataKind::D2r] {
        assert_eq!(kind.to_string().parse::<DataKind>(), Ok(kind));
    }
    assert_eq!(DataKind::default(), DataKind::Legacy);
    assert_eq!(DataKind::D2rNative.name(), "d2r-native");
    assert!("d2r-native".parse::<DataKind>().is_err());
    assert!("Legacy".parse::<DataKind>().is_err());
    assert!("".parse::<DataKind>().is_err());
    assert_eq!(DataRoot::legacy("x"), DataRoot::new(DataKind::Legacy, "x"));
}

#[test]
fn loose_members_resolve_without_regard_to_case_and_report_the_on_disk_path() {
    let root = loose_tree();
    let mut loose = LooseDirectory::open(&root.0).unwrap();
    let cases: [(&str, &str, &[u8]); 4] = [
        (r"data\global\excel\colors.txt", "data/global/excel/Colors.txt", b"Transform Color\tCode\nWhite\twhit\n"),
        ("DATA/GLOBAL/EXCEL/COLORS.TXT", "data/global/excel/Colors.txt", b"Transform Color\tCode\nWhite\twhit\n"),
        (r"DATA\GLOBAL\TILES\Act1\Town\TownN1.ds1", "data/global/tiles/ACT1/Town/townN1.ds1", b"ds1 bytes"),
        (r"data\global\AnimData.d2", "data/global/animdata.d2", b"anim"),
    ];
    for (member, origin, bytes) in cases {
        let expected = Some(ArchiveMember {
            archive: origin.to_owned(),
            bytes: bytes.to_vec(),
        });
        assert_eq!(loose.read(member).unwrap(), expected, "{member}");
        assert_eq!(loose.read_bounded(member, bytes.len() as u32).unwrap(), expected, "{member}");
    }
    // Members the rules do not convert come back as stored.
    let mut data = DataRoot::new(DataKind::D2r, &root.0).open(true).unwrap();
    assert_eq!(data.kind(), DataKind::D2r);
    assert_eq!(
        data.read(r"DATA\GLOBAL\TILES\Act1\Town\TownN1.ds1").unwrap(),
        Some(ArchiveMember { archive: "data/global/tiles/ACT1/Town/townN1.ds1".into(), bytes: b"ds1 bytes".to_vec() })
    );
    // A missing file or directory is a missing member.
    assert_eq!(data.read(r"data\global\excel\missing.txt").unwrap(), None);
    assert_eq!(data.read(r"data\global\tiles\missing.ds1").unwrap(), None);
    assert_eq!(data.read("absent").unwrap(), None);
}

#[test]
fn loose_reads_check_the_bound_before_reading_and_on_cached_bytes() {
    let root = loose_tree();
    let mut data = LooseDirectory::open(&root.0).unwrap();
    let path = root.0.join("data/global/excel/armor.txt");
    let member = r"data\global\excel\armor.txt";
    assert!(matches!(
        data.read_bounded(member, 3),
        Err(ArchiveError::ReadLimit { path: refused, declared_bytes: 10, max_decoded_bytes: 3, .. })
            if refused == fs::canonicalize(&path).unwrap()
    ));
    assert_eq!(data.read(member).unwrap().unwrap().bytes, b"name\tcode\n");
    // The bytes are kept: a later change on disk is not seen, and the bound still applies.
    fs::write(&path, b"changed").unwrap();
    assert_eq!(data.read("DATA/global/Excel/ARMOR.txt").unwrap().unwrap().bytes, b"name\tcode\n");
    assert!(matches!(
        data.read_bounded(member, 9),
        Err(ArchiveError::ReadLimit { declared_bytes: 10, max_decoded_bytes: 9, .. })
    ));
    assert_eq!(data.cache.len(), 1);
}

#[test]
fn loose_member_names_must_be_plain_relative_paths() {
    let root = loose_tree();
    root.write("outside.txt", b"outside");
    let mut data = DataSource::open_d2r(&root.0.join("data").join("..")).unwrap();
    for member in [
        "",
        r"\data\global\excel\levels.txt",
        "/data/global/excel/levels.txt",
        r"data\..\outside.txt",
        r"..\outside.txt",
        r"data\.\global\excel\levels.txt",
        r"data\\global\excel\levels.txt",
        r"data\global\excel\",
        r"C:\data\global\excel\levels.txt",
        r"data\global\excel\levels.txt:stream",
        "data\\global\\excel\\levels.txt\0",
    ] {
        assert!(
            matches!(data.read(member), Err(ArchiveError::InvalidMember { member: refused }) if refused == member),
            "{member:?}"
        );
    }
    // A file where a directory is expected is refused, not reported missing.
    assert!(matches!(
        data.read(r"data\global\animdata.d2\inner"),
        Err(ArchiveError::LooseRefused { reason: "is not a directory", .. })
    ));
    // A directory is not a member.
    assert!(matches!(
        data.read(r"data\global\excel"),
        Err(ArchiveError::LooseRead { .. })
    ));
}

#[cfg(unix)]
#[test]
fn loose_members_never_follow_symbolic_links() {
    let root = loose_tree();
    let outside = TestDirectory::new();
    outside.write("secret.txt", b"secret");
    outside.write("excel/levels.txt", b"elsewhere");
    let excel = root.0.join("data/global/excel");
    let tiles = root.0.join("data/global/tiles");
    std::os::unix::fs::symlink(outside.0.join("secret.txt"), tiles.join("linked.ds1")).unwrap();
    std::os::unix::fs::symlink(outside.0.join("excel"), root.0.join("data/global/other")).unwrap();
    std::os::unix::fs::symlink(excel.join("armor.txt"), excel.join("alias.txt")).unwrap();
    let mut data = DataSource::open_d2r(&root.0).unwrap();
    for (member, link) in [
        (r"data\global\tiles\linked.ds1", "data/global/tiles/linked.ds1"),
        (r"data\global\other\levels.txt", "data/global/other"),
        (r"data\global\excel\alias.txt", "data/global/excel/alias.txt"),
    ] {
        assert!(
            matches!(
                data.read(member),
                Err(ArchiveError::LooseRefused { path, reason: "is a symbolic link", .. })
                    if path == fs::canonicalize(&root.0).unwrap().join(link)
            ),
            "{member}"
        );
    }
    // The root itself may be reached through a link; it is resolved once at open.
    let linked_root = outside.0.join("root");
    std::os::unix::fs::symlink(&root.0, &linked_root).unwrap();
    let mut data = DataSource::open_d2r(&linked_root).unwrap();
    assert_eq!(data.read(r"data\global\tiles\ACT1\Town\townN1.ds1").unwrap().unwrap().bytes, b"ds1 bytes");
}

#[test]
fn rejects_ambiguous_names_on_case_sensitive_filesystems() {
    let root = loose_tree();
    let first = root.0.join("data/global/excel/Levels.txt");
    let second = root.0.join("data/global/excel/LEVELS.TXT");
    assert!(first.exists());
    match fs::File::create_new(&second) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return,
        Err(error) => panic!("could not create {}: {error}", second.display()),
    }
    let mut data = DataSource::open_d2r(&root.0).unwrap();
    assert!(matches!(
        data.read(r"data\global\excel\armor.txt"),
        Err(ArchiveError::Ambiguous { .. })
    ));
    assert!(matches!(
        LooseDirectory::open(&root.0).unwrap().read(r"data\global\excel\colors.txt"),
        Err(ArchiveError::Ambiguous { .. })
    ));
    assert!(matches!(
        data.with_mod_dir(&root.0.join("data/global/excel")),
        Err(ArchiveError::Ambiguous { .. })
    ));
}

#[test]
fn a_loose_root_needs_a_data_directory() {
    let root = TestDirectory::new();
    assert!(matches!(
        DataSource::open_d2r(&root.0),
        Err(ArchiveError::Missing { path }) if path.ends_with("data")
    ));
    let file = root.write("Data", b"not a directory");
    assert!(matches!(
        DataSource::open_d2r(&file),
        Err(ArchiveError::Directory { .. })
    ));
    assert!(matches!(
        DataSource::open_d2r(&root.0.join("absent")),
        Err(ArchiveError::Directory { .. })
    ));
    fs::remove_file(&file).unwrap();
    fs::create_dir(root.0.join("DATA")).unwrap();
    assert!(DataSource::open_d2r(&root.0).is_ok());
}

#[test]
fn compiled_tables_come_from_the_archives_or_from_the_converted_text_tables() {
    let root = loose_tree();
    root.write("data/global/excel/colors.bin", b"stale compiled copy");
    let mut loose = DataRoot::new(DataKind::D2r, &root.0).open(true).unwrap();
    // The later build's compiled tables are never read: every compiled table is built from the
    // converted text tables, and this tree's tables lack rows the rules name.
    for member in [r"data\global\excel\colors.bin", r"DATA\GLOBAL\EXCEL\Missing.BIN"] {
        for _ in 0..2 {
            assert!(matches!(loose.read(member), Err(ArchiveError::MissingKeys { .. })), "{member}");
        }
    }

    let archives = TestDirectory::new();
    archives.write_archive(
        "d2data.mpq",
        &[
            (r"data\global\excel\levels.bin", b"\x01\0\0\0compiled"),
            (r"data\global\excel\levels.txt", b"Name\tId\n"),
        ],
    );
    let mut legacy = DataRoot::legacy(&archives.0).open(false).unwrap();
    assert_eq!(legacy.kind(), DataKind::Legacy);
    let compiled = Some(ArchiveMember {
        archive: "d2data.mpq".into(),
        bytes: b"\x01\0\0\0compiled".to_vec(),
    });
    assert_eq!(legacy.read(r"data\global\excel\levels.bin").unwrap(), compiled);
    assert_eq!(legacy.compiled_table(r"data\global\excel\levels.bin", 12).unwrap(), compiled);
    assert!(matches!(
        legacy.read_bounded(r"data\global\excel\levels.bin", 11),
        Err(ArchiveError::ReadLimit { declared_bytes: 12, max_decoded_bytes: 11, .. })
    ));
    assert_eq!(legacy.read(r"data\global\excel\levels.txt").unwrap().unwrap().bytes, b"Name\tId\n");
    assert_eq!(legacy.read(r"data\global\excel\missing.bin").unwrap(), None);
    // The legacy layout still requires the expansion archive when asked for it.
    assert!(matches!(
        DataRoot::legacy(&archives.0).open(true),
        Err(ArchiveError::Missing { .. })
    ));
    assert!(is_compiled_table(r"data\global\excel\B.BIN") && !is_compiled_table("a/B.BIN"));
    assert!(!is_compiled_table(r"data\global\excel\binary.txt") && !is_compiled_table("bin"));
    assert!(is_text_table(r"DATA\Global/EXCEL\levels.TXT"));
    for member in [r"data\global\excel\levels.bin", r"x\data\global\excel\levels.txt", r"global\excel\levels.txt", "levels.txt"] {
        assert!(!is_text_table(member), "{member}");
    }
}

/// A mod tree that overrides `levels.txt` and `colors.txt` and also carries files that are not
/// text tables.
fn mod_tree() -> TestDirectory {
    let root = TestDirectory::new();
    root.write("Data/Global/Excel/LEVELS.txt", b"Name\tId\nModded\t1\n");
    root.write("Data/Global/Excel/levels.bin", b"ignored compiled copy");
    root.write("Data/Global/Excel/colors.txt", b"Transform Color\tCode\nModded\tmodd\n");
    root.write("Data/Global/tiles/ACT1/Town/townN1.ds1", b"modded ds1");
    root
}

fn mod_archives() -> TestDirectory {
    let archives = TestDirectory::new();
    archives.write_archive(
        "d2data.mpq",
        &[
            (r"data\global\excel\levels.bin", b"\x01\0\0\0compiled"),
            (r"data\global\excel\levels.txt", b"Name\tId\n"),
            (r"data\global\excel\armor.bin", b"\0\0\0\0"),
            (r"data\global\excel\armor.txt", b"name\tcode\n"),
            (r"data\global\tiles\ACT1\Town\townN1.ds1", b"archive ds1"),
        ],
    );
    archives
}

#[test]
fn flat_mod_tables_override_only_excel_text_and_trigger_a_legacy_compile() {
    let archives = mod_archives();
    let mods = mod_tree();
    let flat = mods.0.join("Data/Global/Excel");
    let mut data = DataRoot::legacy(&archives.0).with_mod_dir(Some(flat.clone())).open(false).unwrap();
    let member = r"data\global\excel\levels.txt";
    assert!(matches!(
        data.read_bounded(member, 16),
        Err(ArchiveError::ReadLimit { path, declared_bytes: 17, .. })
            if path == fs::canonicalize(flat.join("LEVELS.txt")).unwrap()
    ));
    let found = data.read("DATA/Global/Excel/Levels.TXT").unwrap().unwrap();
    assert_eq!(found.archive, "mod:LEVELS.txt");
    assert_eq!(found.bytes, b"Name\tId\nModded\t1\n");
    assert!(matches!(data.read_bounded(member, 16), Err(ArchiveError::ReadLimit { .. })));
    assert_eq!(data.read(r"data\global\excel\armor.txt").unwrap().unwrap().archive, "d2data.mpq");
    assert_eq!(data.read(r"data\global\excel\missing.txt").unwrap(), None);
    assert!(matches!(data.read(r"data\global\excel\levels.bin"), Err(ArchiveError::Compile { .. })));

    let overrides = data.mods.as_mut().unwrap();
    for name in [
        "levels.txt",
        "data/global/levels.txt",
        "data/global/excel/base/levels.txt",
        "data/global/excel/levels.bin",
    ] {
        assert_eq!(overrides.read(name).unwrap(), None, "{name}");
    }
    for name in ["../levels.txt", r"data\global\excel\..\levels.txt", "data/global/excel/C:levels.txt"] {
        assert!(matches!(overrides.read(name), Err(ArchiveError::InvalidMember { .. })), "{name}");
    }
}

#[test]
fn legacy_overrides_enforce_record_limits_after_skipping_expansion_rows() {
    let archives = mod_archives();
    let mods = TestDirectory::new();
    for file in data_tables::source_files() {
        mods.write(&file, b"*comment\r\nrow\r\n");
    }
    let root = DataRoot::legacy(&archives.0).with_mod_dir(Some(mods.0.clone()));
    let member = "data/global/excel/levels.bin";
    for (file, column, limit) in [
        ("pettype.txt", "pet type", 255),
        ("itemstatcost.txt", "stat", 511),
        ("states.txt", "state", 255),
        ("monequip.txt", "level", 32766),
        ("levels.txt", "Id", 1023),
    ] {
        // Repeated names share their lookup index but still occupy separate records.
        let valid = format!("{column}\r\nExpansion\r\n{}", "1\r\n".repeat(limit));
        mods.write(file, format!("{valid}1\r\n").as_bytes());
        let mut data = root.open(false).unwrap();
        let Err(ArchiveError::Compile { source, .. }) = data.read_gameplay(member) else {
            panic!("expected an excessive row count in {file}");
        };
        assert_eq!(source.at.file, file);
        assert_eq!(source.at.line, Some(limit as u32 + 3));
        assert_eq!(source.kind, data_tables::ErrorKind::TooManyRows { count: limit + 1, limit });
        mods.write(file, valid.as_bytes());
    }
    let levels = root.open(false).unwrap().read_gameplay(member).unwrap().unwrap();
    assert_eq!(&levels.bytes[..4], &1023u32.to_le_bytes());
}

#[test]
fn flat_mod_tables_cannot_replace_the_data_root_or_supply_a_missing_build() {
    let mods = mod_tree();
    let flat = mods.0.join("Data/Global/Excel");
    assert!(matches!(DataSource::open_d2r(&flat), Err(ArchiveError::Missing { .. })));
    assert!(matches!(DataRoot::legacy(&flat).open(false), Err(ArchiveError::Missing { .. })));

    let tree = loose_tree();
    let root = DataRoot::new(DataKind::D2r, &tree.0).with_mod_dir(Some(flat.clone()));
    let mut data = root.open(true).unwrap();
    assert_eq!(data.read(r"data\global\excel\colors.txt").unwrap().unwrap().archive, "mod:colors.txt");
    assert!(matches!(data.read(r"data\global\excel\levels.txt"), Err(ArchiveError::MissingKeys { .. })));
    fs::rename(tree.0.join("data/global/dataversionbuild.txt"), flat.join("dataversionbuild.txt")).unwrap();
    assert!(matches!(root.open(true), Err(ArchiveError::MissingKeys { member, .. }) if member == BUILD));
}

#[test]
fn loose_mod_tables_precede_extracted_d2r_base_tables_and_ignore_flat_files() {
    let tree = loose_tree();
    let mods = mod_tree();
    let excel = mods.0.join("Data/Global/Excel");
    fs::create_dir(excel.join("Base")).unwrap();
    fs::rename(excel.join("colors.txt"), excel.join("Base/Colors.TXT")).unwrap();
    mods.write("colors.txt", b"ignored");
    mods.write("armor.txt", b"ignored");
    let colors = r"data\global\excel\colors.txt";
    let root = DataRoot::new(DataKind::D2r, &tree.0).with_mod_dir(Some(mods.0.clone()));
    let mut data = root.open(true).unwrap();
    assert_eq!(data.read(colors).unwrap().unwrap().archive, "mod:Data/Global/Excel/Base/Colors.TXT");
    let archives = mod_archives();
    let mut legacy = DataRoot::legacy(&archives.0).with_mod_dir(Some(mods.0.clone())).open(false).unwrap();
    assert_eq!(legacy.read(colors).unwrap(), None);
    assert_eq!(legacy.read(r"data\global\excel\armor.txt").unwrap().unwrap().archive, "d2data.mpq");

    fs::copy(excel.join("Base/Colors.TXT"), excel.join("colors.txt")).unwrap();
    assert_eq!(root.open(true).unwrap().read(colors).unwrap().unwrap().archive, "mod:Data/Global/Excel/colors.txt");
}

#[cfg(unix)]
#[test]
fn flat_mod_tables_refuse_symbolic_links() {
    let mods = mod_tree();
    let flat = mods.0.join("Data/Global/Excel");
    let archives = mod_archives();
    std::os::unix::fs::symlink(archives.0.join("d2data.mpq"), flat.join("armor.txt")).unwrap();
    let mut data = DataRoot::legacy(&archives.0).with_mod_dir(Some(flat)).open(false).unwrap();
    assert!(matches!(data.read(r"data\global\excel\armor.txt"), Err(ArchiveError::LooseRefused { .. })));
}

#[test]
fn a_mod_directory_replaces_text_tables_and_builds_their_compiled_tables_from_them() {
    let mods = mod_tree();
    let archives = mod_archives();
    let root = DataRoot::legacy(&archives.0).with_mod_dir(Some(mods.0.clone()));
    let mut data = root.open(false).unwrap();
    let modded = Some(ArchiveMember {
        archive: "mod:Data/Global/Excel/LEVELS.txt".into(),
        bytes: b"Name\tId\nModded\t1\n".to_vec(),
    });
    assert_eq!(data.read(r"data\global\excel\levels.txt").unwrap(), modded);
    assert_eq!(data.read_bounded("DATA/GLOBAL/EXCEL/Levels.txt", 17).unwrap(), modded);
    assert!(matches!(
        data.read_bounded(r"data\global\excel\levels.txt", 16),
        Err(ArchiveError::ReadLimit { declared_bytes: 17, max_decoded_bytes: 16, .. })
    ));
    // Tables the mod does not carry, and members that are not text tables, come from the data.
    assert_eq!(data.read(r"data\global\excel\armor.txt").unwrap().unwrap().archive, "d2data.mpq");
    // Every compiled table is built from the text tables, the overridden ones and the
    // archive's, never taken from the archive: one table's records index another's rows.
    for member in [r"data\global\excel\levels.bin", r"data\global\excel\armor.bin"] {
        let found = data.read(member);
        assert!(matches!(found, Err(ArchiveError::Compile { .. })), "{member}: {found:?}");
    }
    // A compile that failed never counts as the data's own.
    assert!(!data.is_shipped(COMPILED_ORIGIN, "Patch_D2.mpq"));
    assert_eq!(
        data.read(r"data\global\tiles\ACT1\Town\townN1.ds1").unwrap().unwrap().bytes,
        b"archive ds1"
    );
    assert_eq!(data.read(r"data\global\excel\missing.txt").unwrap(), None);

    // Without the mod directory the archive bytes come back unchanged.
    let mut plain = DataRoot::legacy(&archives.0).open(false).unwrap();
    assert_eq!(
        plain.read(r"data\global\excel\levels.bin").unwrap(),
        Some(ArchiveMember { archive: "d2data.mpq".into(), bytes: b"\x01\0\0\0compiled".to_vec() })
    );
    assert_eq!(plain.read(r"data\global\excel\levels.txt").unwrap().unwrap().bytes, b"Name\tId\n");

    // The mod directory applies to the later build's layout too.
    let tree = loose_tree();
    let mut loose = DataRoot::new(DataKind::D2r, &tree.0)
        .with_mod_dir(Some(mods.0.clone()))
        .open(true)
        .unwrap();
    assert_eq!(loose.read(r"data\global\excel\colors.txt").unwrap().unwrap().archive, "mod:Data/Global/Excel/colors.txt");
    // A mod table goes through the same rules: this one lacks rows the rules name.
    assert!(matches!(loose.read(r"data\global\excel\levels.txt"), Err(ArchiveError::MissingKeys { .. })));
    assert!(matches!(loose.read(r"data\global\excel\armor.txt"), Err(ArchiveError::MissingKeys { .. })));
    // A tile the mod carries is not a table: the later build's own is read.
    assert_eq!(loose.read(r"data\global\tiles\ACT1\Town\townN1.ds1").unwrap().unwrap().bytes, b"ds1 bytes");
    let empty = TestDirectory::new();
    assert!(matches!(
        DataRoot::legacy(&archives.0).with_mod_dir(Some(empty.0.clone())).open(false),
        Err(ArchiveError::Missing { .. })
    ));
    empty.write("levels.bin", b"ignored");
    fs::create_dir(empty.0.join("levels.txt")).unwrap();
    assert!(matches!(
        DataRoot::legacy(&archives.0).with_mod_dir(Some(empty.0.clone())).open(false),
        Err(ArchiveError::Missing { .. })
    ));
}

#[test]
fn only_the_layouts_own_files_count_as_shipped() {
    let archives = TestDirectory::new();
    archives.write_archive("d2data.mpq", &[(r"data\global\excel\levels.txt", b"Name\tId\n")]);
    let legacy = DataRoot::legacy(&archives.0).open(false).unwrap();
    assert!(legacy.is_shipped("Patch_D2.mpq", "Patch_D2.mpq"));
    assert!(legacy.is_shipped("patch_d2.MPQ", "Patch_D2.mpq"));
    assert!(!legacy.is_shipped("d2data.mpq", "Patch_D2.mpq"));
    assert!(!legacy.is_shipped(COMPILED_ORIGIN, "Patch_D2.mpq"));
    assert!(!legacy.is_shipped("mod:data/global/excel/levels.txt", "d2data.mpq"));

    let tree = loose_tree();
    let later = DataRoot::new(DataKind::D2r, &tree.0).open(true).unwrap();
    // The later build's files are not split into archives: any of its own files will do.
    assert!(later.is_shipped("storage:data/global/tiles/act1/town/townn1.ds1", "d2data.mpq"));
    assert!(later.is_shipped("data/global/tiles/ACT1/Town/townN1.ds1", "Patch_D2.mpq"));
    assert!(!later.is_shipped("mod:data/global/tiles/ACT1/Town/townN1.ds1", "d2data.mpq"));
    // A compiled table counts once it was built: none has been yet.
    assert!(!later.is_shipped(COMPILED_ORIGIN, "Patch_D2.mpq"));
}

#[test]
fn an_installation_is_read_through_its_storage() {
    let root = loose_tree();
    root.write(".build.info", b"");
    assert!(matches!(
        DataSource::open_d2r(&root.0),
        Err(ArchiveError::StorageOpen { path, .. }) if path == root.0
    ));
    // A directory named like the marker is not one.
    fs::remove_file(root.0.join(".build.info")).unwrap();
    fs::create_dir(root.0.join(".build.info")).unwrap();
    assert!(DataSource::open_d2r(&root.0).is_ok());
}

/// The other members the host reads besides the maps and tiles.
const OTHER_MEMBERS: [&str; 6] = [
    r"data\global\animdata.d2",
    r"data\global\expfield.d2",
    r"data\local\lng\eng\string.tbl",
    r"data\local\lng\eng\expansionstring.tbl",
    r"data\local\lng\eng\patchstring.tbl",
    r"data\global\tiles\ACT1\TOWN\townN1.ds1",
];

#[test]
fn the_later_layout_names_a_build_the_rules_were_checked_against() {
    let root = loose_tree();
    let open = |unverified: bool| DataRoot::new(DataKind::D2r, &root.0).with_unverified_build(unverified).open(true);
    assert!(open(false).unwrap().later_report().notes().is_empty());
    root.write("data/global/dataversionbuild.txt", b"\xef\xbb\xbf95032\n");
    open(false).unwrap();
    // A build the rules were not checked against is refused, unless asked for; then the report
    // says so.
    root.write("data/global/dataversionbuild.txt", b"12345");
    match open(false) {
        Err(ArchiveError::UnverifiedBuild { build, verified }) => {
            assert_eq!(build, 12345);
            assert!(verified.contains(&93847) && verified.contains(&95032), "{verified:?}");
        }
        other => panic!("{other:?}"),
    }
    let data = open(true).unwrap();
    assert_eq!(data.later_report().counts().get(&Finding::UnverifiedBuild), Some(&1));
    root.write("data/global/dataversionbuild.txt", b"build");
    assert!(matches!(open(true), Err(ArchiveError::Layout { .. })));
    fs::remove_file(root.0.join("data/global/dataversionbuild.txt")).unwrap();
    assert!(matches!(open(true), Err(ArchiveError::MissingKeys { .. })));
    // The legacy layout names no build.
    let archives = TestDirectory::new();
    archives.write_archive("d2data.mpq", &[(r"data\global\excel\levels.txt", b"Name\tId\n")]);
    assert!(DataRoot::legacy(&archives.0).open(false).unwrap().later_report().notes().is_empty());
}

#[test]
fn the_later_layout_needs_no_classic_install() {
    let root = loose_tree();
    let mut data = DataRoot::new(DataKind::D2r, &root.0).open(true).unwrap();
    // A table that lacks rows the rules name is refused, naming them, and refused again.
    for _ in 0..2 {
        match data.read(r"data\global\excel\levels.txt") {
            Err(ArchiveError::MissingKeys { member, keys }) => {
                assert_eq!(member, r"data\global\excel\levels.txt");
                assert!(!keys.is_empty());
            }
            other => panic!("{other:?}"),
        }
    }
    // A table the later build lacks is built by the rules.
    let arena = data.read(r"data\global\excel\arena.txt").unwrap().unwrap();
    assert_eq!(arena.archive, "compatibility rules");
    assert!(arena.bytes.starts_with(b"Arena\t"), "{:?}", String::from_utf8_lossy(&arena.bytes));
}

#[test]
fn native_d2r_requires_a_supported_build_in_the_data_store() {
    let tree = loose_tree();
    let mods = mod_tree();
    let version = "data/global/dataversionbuild.txt";
    mods.write("Data/Global/dataversionbuild.txt", b"93847");
    let root = DataRoot::native_d2r(&tree.0)
        .with_mod_dir(Some(mods.0.clone()))
        .with_unverified_build(true);
    assert!(root.is_native_d2r());
    assert_eq!(root.open(false).unwrap().data_build().unwrap(), Some(93847));
    tree.write(version, b"\xef\xbb\xbf95032\r\n");
    assert_eq!(root.open(true).unwrap().data_build().unwrap(), Some(95032));
    tree.write(version, b"12345");
    for result in [root.open(false), DataSource::open_native_d2r(&tree.0)] {
        let error = result.unwrap_err().to_string();
        assert!(error.contains("12345") && error.contains("95032") && error.contains("93847"), "{error}");
    }
    let store = Box::new(LooseDirectory::open(&tree.0).unwrap());
    let mut direct = DataSource::from_store(DataKind::D2rNative, store);
    assert!(direct.read(ANIMDATA).is_err());
    assert!(direct.compiled_table("data/global/excel/colors.bin", 16).is_err());
    tree.write(version, b"bad build");
    assert!(matches!(root.open(true), Err(ArchiveError::Layout { .. })));
    fs::remove_file(tree.0.join(version)).unwrap();
    assert!(matches!(root.open(true), Err(ArchiveError::MissingKeys { .. })));
}

#[test]
fn native_d2r_reads_original_members_without_classic_fallbacks() {
    let tree = loose_tree();
    tree.write("data/global/excel/base/Levels.txt", b"other bank");
    tree.write("data/global/excel/base/skills.txt", b"only in base");
    tree.write("data/global/excel/levels.bin", b"native binary");
    tree.write("data/local/lng/strings/ui.json", b"[]");
    let mut data = DataSource::open_native_d2r(&tree.0).unwrap();
    assert!(data.is_native_d2r());
    assert!(data.converter().is_err());
    let mut loose = LooseDirectory::open(&tree.0).unwrap();
    for member in [
        r"DATA\Global\Excel\levels.TXT",
        "data/global/excel/levels.bin",
        "data/local/lng/strings/ui.json",
        ANIMDATA,
        OTHER_MEMBERS[5],
    ] {
        let found = data.read(member).unwrap().unwrap();
        assert!(data.is_shipped(&found.archive, "Patch_D2.mpq"));
        assert_eq!(Some(found), loose.read(member).unwrap(), "{member}");
    }
    for member in ["data/global/excel/skills.txt", "data/global/excel/arena.txt", strings::STRING_MEMBERS[0]] {
        assert_eq!(data.read(member).unwrap(), None, "{member}");
    }
    let binary = "data/global/excel/levels.bin";
    assert_eq!(data.read_bounded(binary, 13).unwrap(), loose.read(binary).unwrap());
    assert!(matches!(data.read_bounded(binary, 12), Err(ArchiveError::ReadLimit { .. })));
    assert!(data.later_report().notes().is_empty());
    assert!(data.compiled.is_none());
    // This incomplete tree cannot be compiled. A shipped binary must never mask that.
    assert!(data.compiled_table(binary, 13).is_err());
    assert!(data.read_gameplay(binary).is_err());
    assert_eq!(data.read(binary).unwrap(), loose.read(binary).unwrap());
}

#[test]
fn live_cache_identity_detaches_legacy_members_and_compiled_tables_on_override() {
    let archives = mod_archives();
    let empty = TestDirectory::new();
    fs::create_dir(empty.0.join("data")).unwrap();
    let mods = mod_tree();
    let root = DataRoot::legacy(&archives.0).with_mod_dir(Some(empty.0.clone()));
    root.share_reads();
    let text = "data/global/excel/levels.txt";
    let binary = "data/global/excel/levels.bin";
    let colors = "data/global/excel/colors.txt";
    let mut source = root.open(false).unwrap();
    let original = source.read(text).unwrap().unwrap();
    let shipped = source.read_gameplay(binary).unwrap().unwrap();

    // The override needs a fresh compile. The small test archive lacks required inputs.
    let mut changed = source.with_mod_dir(&mods.0).unwrap();
    assert_eq!(changed.read(text).unwrap().unwrap().bytes, b"Name\tId\nModded\t1\n");
    assert!(matches!(changed.read_gameplay(binary), Err(ArchiveError::Compile { .. })));
    assert!(changed.read(colors).unwrap().is_some());
    let mut unchanged = root.open(false).unwrap();
    assert_eq!(unchanged.read(text).unwrap(), Some(original));
    assert_eq!(unchanged.read_gameplay(binary).unwrap(), Some(shipped));
    assert_eq!(unchanged.read(colors).unwrap(), None);
}

#[test]
fn live_cache_identity_rechecks_converted_tables_after_configuration_changes() {
    static OTHER_BUILD: Rules = Rules { builds: &[95032], ..d2_compat::LATER_BUILD };
    let tree = loose_tree();
    let mods = mod_tree();
    let root = DataRoot::new(DataKind::D2r, &tree.0);
    root.share_reads();
    let colors = "data/global/excel/colors.txt";
    let mut source = root.open(true).unwrap();
    let original = source.read(colors).unwrap().unwrap();
    let mut changed = source.with_mod_dir(&mods.0).unwrap();
    let replacement = changed.read(colors).unwrap().unwrap();
    assert_ne!(replacement.bytes, original.bytes);
    assert_eq!(replacement.archive, "mod:Data/Global/Excel/colors.txt");
    assert_eq!(root.open(true).unwrap().read(colors).unwrap(), Some(original));

    let mut restricted = root.open(true).unwrap().with_rules(&OTHER_BUILD);
    assert!(matches!(restricted.read(colors), Err(ArchiveError::UnverifiedBuild { .. })));
    let mut allowed = restricted.with_unverified_build(true);
    assert!(allowed.read(colors).unwrap().is_some());
    let mut strict = allowed.with_unverified_build(false);
    assert!(matches!(strict.read(colors), Err(ArchiveError::UnverifiedBuild { .. })));
}

#[test]
fn native_d2r_isolates_shared_reads_and_text_overrides() {
    let tree = loose_tree();
    let mods = mod_tree();
    mods.write("Data/Global/Excel/base/armor.txt", b"other bank");
    let native = DataRoot::native_d2r(&tree.0);
    let compat = DataRoot::new(DataKind::D2r, &tree.0);
    native.share_reads();
    compat.share_reads();
    let levels = "data/global/excel/levels.txt";
    let shipped = native.open(false).unwrap().read(levels).unwrap().unwrap();
    let mut classic = compat.open(true).unwrap();
    assert!(matches!(classic.read(levels), Err(ArchiveError::MissingKeys { .. })));
    assert!(classic.read("data/global/excel/arena.txt").unwrap().is_some());
    for dir in [mods.0.clone(), mods.0.join("Data/Global/Excel")] {
        let modded = native.clone().with_mod_dir(Some(dir.clone()));
        modded.share_reads();
        for mut data in [modded.open(false).unwrap(), native.open(true).unwrap().with_mod_dir(&dir).unwrap()] {
            let found = data.read(levels).unwrap().unwrap();
            assert!(!data.is_shipped(&found.archive, "Patch_D2.mpq"));
            assert_eq!(found.bytes, b"Name\tId\nModded\t1\n");
            assert!(matches!(data.read_bounded(levels, 1), Err(ArchiveError::ReadLimit { .. })));
            assert_eq!(data.read("data/global/excel/armor.txt").unwrap().unwrap().bytes, b"name\tcode\n");
            assert_eq!(data.read(OTHER_MEMBERS[5]).unwrap().unwrap().bytes, b"ds1 bytes");
        }
    }
    let mut data = native.open(true).unwrap();
    assert_eq!(data.read("data/global/excel/arena.txt").unwrap(), None);
    assert_eq!(data.read(levels).unwrap(), Some(shipped));
    assert!(matches!(data.read_bounded(levels, 1), Err(ArchiveError::ReadLimit { .. })));
}

#[test]
fn native_d2r_installed_tables_keep_their_rows_and_widths() {
    let mut paths = Vec::new();
    for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        if let Some(value) = std::env::var_os(variable) {
            paths.extend(std::env::split_paths(&value));
        }
    }
    if paths.is_empty() {
        eprintln!("skipped: no D2R extraction or installation configured");
        return;
    }
    for path in paths {
        eprintln!("{}", path.display());
        let mut data = DataSource::open_native_d2r(&path).unwrap();
        let build = data.data_build().unwrap().unwrap();
        assert!(matches!(build, 95032 | 93847));
        let mut table = |file: &str| {
            let member = format!("data/global/excel/{file}");
            let found = data.read(&member).unwrap().unwrap();
            let origin = found.archive.strip_prefix("storage:").unwrap_or(&found.archive);
            assert!(origin.eq_ignore_ascii_case(&member), "{origin}");
            found.bytes
        };
        let stats = table("itemstatcost.txt");
        let text = String::from_utf8_lossy(&stats);
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        let rows: Vec<_> = lines.collect();
        let cell = |id: usize, name: &str| {
            let column = header.split('\t').position(|field| field == name).unwrap();
            rows[id].split('\t').nth(column).unwrap()
        };
        assert_eq!(rows.len(), 368);
        assert_eq!(cell(367, "Stat"), "heraldtier");
        for id in [36, 37, 39, 41, 43, 45] {
            assert_eq!(cell(id, "Save Bits"), "9");
            assert_eq!(cell(id, "Save Add"), "200");
        }
        for id in [166, 342, 343, 344, 345, 346, 347, 348] {
            assert_eq!(cell(id, "Send Param Bits"), "16");
        }
        assert_eq!(String::from_utf8_lossy(&table("skills.txt")).lines().skip(1).count(), 429);
        let misc = table("misc.txt");
        let text = String::from_utf8_lossy(&misc);
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        let code = header.split('\t').position(|field| field == "code").unwrap();
        assert_eq!(lines.next_back().unwrap().split('\t').nth(code), Some("cs2"));
        let groups = table("propertygroups.txt");
        let updated = String::from_utf8_lossy(&groups).lines().any(|line| line.starts_with("eternity-update\t"));
        assert_eq!(updated, build == 95032);
        assert!(data.later_report().notes().is_empty());
        assert!(data.compile_notes().is_empty());
    }
}

#[test]
fn native_d2r_recompiles_after_changing_text_overrides() {
    let tree = TestDirectory::new();
    tree.write("data/global/dataversionbuild.txt", b"95032");
    for file in data_tables::source_files() {
        tree.write(&format!("data/global/excel/{file}"), b"*comment\r\nrow\r\n");
    }
    tree.write("data/global/excel/colors.txt", b"Code\r\norig\r\n");
    tree.write("data/global/excel/base/colors.txt", b"Code\r\nbase\r\n");
    let binary = "data/global/excel/colors.bin";
    tree.write(binary, b"shipped");
    let root = DataRoot::native_d2r(&tree.0);
    root.share_reads();
    let mut data = root.open(true).unwrap();
    let original = data.read_gameplay(binary).unwrap().unwrap();
    assert_eq!(original.bytes, b"\x01\0\0\0orig");
    let mods = mod_tree();
    let mut modified = data.with_mod_dir(&mods.0).unwrap();
    assert_eq!(modified.read(binary).unwrap().unwrap().bytes, b"shipped");
    assert_eq!(modified.compiled_table(binary, 8).unwrap().unwrap().bytes, b"\x01\0\0\0modd");
    assert_eq!(root.open(true).unwrap().read_gameplay(binary).unwrap().unwrap(), original);
}

#[test]
fn native_d2r_base_redirects_top_level_excel_and_isolates_shared_caches() {
    let tree = TestDirectory::new();
    tree.write("data/global/dataversionbuild.txt", b"95032");
    tree.write("data/global/animdata.d2", b"anim");
    for file in data_tables::source_files() {
        tree.write(&format!("data/global/excel/{file}"), b"*comment\r\nrow\r\n");
        tree.write(&format!("data/global/excel/base/{file}"), b"*comment\r\nrow\r\n");
    }
    tree.write("data/global/excel/colors.txt", b"Code\r\nrotw\r\n");
    tree.write("data/global/excel/base/colors.txt", b"Code\r\nbase\r\n");
    let rotw_root = DataRoot::native_d2r(&tree.0);
    let base_root = rotw_root.for_native_edition(2);
    assert!(!rotw_root.is_native_base());
    assert!(base_root.is_native_base());
    assert_eq!(rotw_root.for_native_edition(1), base_root);
    assert_eq!(rotw_root.for_native_edition(3), rotw_root);
    rotw_root.share_reads();
    base_root.share_reads();

    let mut rotw = rotw_root.open(true).unwrap();
    let mut base = base_root.open(true).unwrap();
    assert_eq!(rotw.read("data/global/excel/colors.txt").unwrap().unwrap().bytes, b"Code\r\nrotw\r\n");
    assert_eq!(base.read("data/global/excel/colors.txt").unwrap().unwrap().bytes, b"Code\r\nbase\r\n");
    assert_eq!(base.read("data/global/excel/base/colors.txt").unwrap().unwrap().bytes, b"Code\r\nbase\r\n");
    assert_eq!(base.read("data/global/animdata.d2").unwrap().unwrap().bytes, b"anim");
    assert_eq!(rotw.read_gameplay("data/global/excel/colors.bin").unwrap().unwrap().bytes, b"\x01\0\0\0rotw");
    assert_eq!(base.read_gameplay("data/global/excel/colors.bin").unwrap().unwrap().bytes, b"\x01\0\0\0base");
}

#[test]
fn native_d2r_gameplay_compiles_installed_text_and_shares_server_records() {
    for path in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
    {
        let root = DataRoot::native_d2r(&path);
        root.share_reads();
        let mut data = root.open(true).unwrap();
        let skills = "data/global/excel/skills.bin";
        let raw = data.read(skills).unwrap();
        let compiled = data.compiled_table(skills, u32::MAX).unwrap().unwrap();
        assert_eq!(compiled.archive, COMPILED_ORIGIN);
        assert!(data.is_shipped(&compiled.archive, "Patch_D2.mpq"));
        assert_eq!(data.read(skills).unwrap(), raw);
        let limit = u32::try_from(compiled.bytes.len()).unwrap();
        assert!(matches!(data.read_gameplay_bounded(skills, limit - 1), Err(ArchiveError::ReadLimit { .. })));
        let mut shared = root.open(false).unwrap();
        assert_eq!(shared.read_gameplay_bounded(skills, limit).unwrap().unwrap(), compiled);
        assert!(Arc::ptr_eq(data.compiled.as_ref().unwrap(), shared.compiled.as_ref().unwrap()));
        for (name, count, stride) in [
            ("skills", 429, 0x23c),
            ("monstats", 751, 0x1a8),
            ("itemstatcost", 368, 0x144),
            ("missiles", 742, 0x1a4),
            ("states", 232, 0x3c),
        ] {
            let member = format!("data/global/excel/{name}.bin");
            let bytes = data.read_gameplay(&member).unwrap().unwrap().bytes;
            assert_eq!(bytes.len(), 4 + count * stride, "{member}");
            for (id, row) in bytes[4..].chunks_exact(stride).enumerate() {
                assert_eq!(u16::from_le_bytes([row[0], row[1]]) as usize, id, "{member}");
            }
        }
        for (name, rows) in [("skills_ext", 429u32), ("monstats_ext", 751), ("treasureclassex_ext", 1358)] {
            let member = format!("data/global/excel/{name}.bin");
            let bytes = data.read_gameplay(&member).unwrap().unwrap().bytes;
            assert_eq!(&bytes[..4], &rows.to_le_bytes(), "{member}");
        }
        let experience = data.read_gameplay("data/global/excel/experience.bin").unwrap().unwrap();
        assert_eq!(experience.bytes.len(), 4 + 101 * 36);
        let stats = data.read_gameplay("data/global/excel/itemstatcost.bin").unwrap().unwrap();
        let stat = |id: usize| &stats.bytes[4 + id * 0x144..][..0x144];
        for id in [36, 37, 39, 41, 43, 45] {
            assert_eq!(stat(id)[0x19], 9);
            assert_eq!(&stat(id)[0x1c..0x20], &200u32.to_le_bytes());
        }
        for id in [166, 342, 343, 344, 345, 346, 347, 348] {
            assert_eq!(stat(id)[9], 16);
        }
        let misc = data.read_gameplay("data/global/excel/misc.bin").unwrap().unwrap();
        assert!(misc.bytes[4..].chunks_exact(0x1a8).any(|row| row[0x1a6..] == 999u16.to_le_bytes()));
        for name in ["hiredesc", "arena", "chartemplate", "uniquetitle", "monitempercent"] {
            assert!(data.read_gameplay(&format!("data/global/excel/{name}.bin")).unwrap().is_none());
        }
        assert!(data.later_report().notes().is_empty());
        assert!(data.later.converter.is_none());
    }
}

/// The animation data and the string files go through the rules; a member the rules refuse is
/// refused each time it is read.
#[test]
fn animation_data_and_string_files_are_converted() {
    let root = loose_tree();
    root.write("data/global/animdata.d2", &[0; 256 * 4]);
    let mut data = DataRoot::new(DataKind::D2r, &root.0).open(true).unwrap();
    for _ in 0..2 {
        match data.read(r"data\global\AnimData.d2") {
            Err(ArchiveError::MissingKeys { member, keys }) => {
                assert_eq!(member, r"data\global\AnimData.d2");
                assert!(keys.iter().all(|key| key.starts_with("animdata: no ")), "{keys:?}");
            }
            other => panic!("{other:?}"),
        }
    }
    // Every string file the rules read must be present.
    assert!(matches!(data.read(strings::STRING_MEMBERS[0]), Err(ArchiveError::MissingKeys { .. })));
    let root = loose_tree();
    for file in d2_compat::LATER_BUILD.strings.files {
        root.write(&format!("data/local/lng/strings/{file}"), b"[]");
    }
    root.write(
        "data/local/lng/strings/ui.json",
        "\u{feff}[{\"id\": 5, \"Key\": \"Hello\", \"enUS\": \"Hi\"}, {\"id\": 20001, \"Key\": \"Later\", \"enUS\": \"Then\"}]".as_bytes(),
    );
    let mut data = DataRoot::new(DataKind::D2r, &root.0).open(true).unwrap();
    let files: Vec<ArchiveMember> = strings::STRING_MEMBERS.iter().map(|member| data.read(member).unwrap().unwrap()).collect();
    assert!(files.iter().all(|found| found.archive == "string files"));
    let tables: [Option<strings::StringTable<'_>>; 3] = std::array::from_fn(|index| strings::StringTable::new(&files[index].bytes));
    assert_eq!(strings::lookup_string(&tables, b"Hello"), 5);
    assert_eq!(strings::lookup_string(&tables, b"Later"), 20001);
    assert_eq!(strings::lookup_string(&tables, b"Absent"), 0);
}

#[cfg(unix)]
#[test]
fn save_layout_distinguishes_a_missing_marker_from_a_dangling_link() {
    let root = TestDirectory::new();
    let save = root.write("Hero.d2s", b"save");
    let marker = save_layout_path(&save);
    let target = root.0.join("selected-layout");
    std::os::unix::fs::symlink(&target, &marker).unwrap();
    let error = check_save_layout(&save, DataKind::Legacy).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(error.to_string().contains("Hero.d2s.layout"));
    assert!(!target.exists());
    fs::write(&target, b"d2r\n").unwrap();
    check_save_layout(&save, DataKind::D2r).unwrap();
    fs::remove_file(marker).unwrap();
    check_save_layout(&save, DataKind::Legacy).unwrap();
}

#[test]
fn a_save_is_loaded_only_under_the_layout_it_was_written_under() {
    let root = TestDirectory::new();
    let save = root.write("Hero.d2s", b"save");
    assert_eq!(save_layout_path(&save), root.0.join("Hero.d2s.layout"));
    assert_eq!(save_layout(&save).unwrap(), DataKind::Legacy);
    check_save_layout(&save, DataKind::Legacy).unwrap();
    assert_eq!(check_save_layout(&save, DataKind::D2r).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert!(!save_layout_path(&save).exists());
    fs::write(save_layout_path(&save), "d2r\n").unwrap();
    check_save_layout(&save, DataKind::D2r).unwrap();
    assert!(check_save_layout(&save, DataKind::Legacy).is_err());
    fs::write(save_layout_path(&save), "other").unwrap();
    assert_eq!(save_layout(&save).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// Tables whose compiled bytes differ from the classic archives' under the default profile:
/// the level entry files and object tokens keep the later build's graphics references, two
/// hireling names keep the later build's string keys and one monster name resolves to the id
/// the later string files give it; the character templates are a placeholder.
const PARITY_EXCEPTIONS: [&str; 4] = ["chartemplate", "levels", "monstats", "objects"];

/// Builds every compiled table from each root named by `D2_SERVER_TEST_DATA_D2R`
/// (extracted files or an installation) and compares each with the classic archives named by
/// `D2_SERVER_TEST_DATA`, when both are set: all are byte for byte the same except
/// [`PARITY_EXCEPTIONS`].
#[test]
fn the_later_build_compiles_to_the_classic_tables() {
    let (Some(later), Some(classic)) = (std::env::var_os("D2_SERVER_TEST_DATA_D2R"), std::env::var_os("D2_SERVER_TEST_DATA")) else {
        eprintln!("skipped: D2_SERVER_TEST_DATA_D2R and D2_SERVER_TEST_DATA are not both set");
        return;
    };
    let mut legacy = DataRoot::legacy(classic).open(true).unwrap();
    for path in std::env::split_paths(&later).filter(|path| !path.as_os_str().is_empty()) {
        eprintln!("{}", path.display());
        check_converted_tables(&path, &mut legacy);
    }
}

fn check_converted_tables(later: &Path, legacy: &mut DataSource) {
    let mut data = DataRoot::new(DataKind::D2r, later).open(true).unwrap();
    let mut differ = Vec::new();
    for name in crate::data_tables::TABLES {
        let member = format!(r"data\global\excel\{name}.bin");
        let found = data.read(&member).unwrap_or_else(|error| panic!("{member}: {error}")).unwrap();
        assert_eq!(found.archive, COMPILED_ORIGIN);
        assert!(data.is_shipped(&found.archive, "Patch_D2.mpq"), "{member}");
        let classic = legacy.read(&member).unwrap().unwrap_or_else(|| panic!("no classic {member}"));
        if found.bytes != classic.bytes {
            differ.push(*name);
        }
    }
    differ.sort_unstable();
    assert_eq!(differ, PARITY_EXCEPTIONS, "compiled tables that differ");
    let report = data.later_report();
    assert_eq!(report.counts().get(&Finding::UnverifiedBuild), None);
    let notes = data.compile_notes();
    eprintln!("{} compile notes", notes.len());

    // The later build's own level table as an override: the same tables, which count as the
    // layout's own as well.
    let mods = TestDirectory::new();
    let levels = data.store.read(r"data\global\excel\base\levels.txt").unwrap().unwrap();
    mods.write("data/global/excel/levels.txt", &levels.bytes);
    let mut modded = DataRoot::new(DataKind::D2r, later)
        .with_mod_dir(Some(mods.0.clone()))
        .open(true)
        .unwrap();
    for name in crate::data_tables::TABLES {
        let member = format!(r"data\global\excel\{name}.bin");
        let found = modded.read(&member).unwrap_or_else(|error| panic!("{member}: {error}")).unwrap();
        assert!(modded.is_shipped(&found.archive, "Patch_D2.mpq"), "{member}");
        assert!(found.bytes == data.read(&member).unwrap().unwrap().bytes, "{member}");
    }
}

/// Differences the shipped compiled tables hold against a compile of the shipped text tables:
/// `(file, byte offset, compiled, shipped)`. The shipped monster table stores the not-found
/// string id for one name key that the shipped string tables do contain.
const SHIPPED_DIFFERENCES: &[(&str, usize, u8, u8)] = &[
    ("monstats.bin", 4 + 707 * 0x1a8 + 6, 0x92, 0x06),
    ("monstats.bin", 4 + 707 * 0x1a8 + 7, 0x2b, 0x15),
];

/// Puts unmodified text tables of the classic archives named by `D2_SERVER_TEST_DATA` into an
/// override directory, one table and then every one, and compiles them under the legacy layout:
/// every compiled table is byte for byte the shipped one apart from [`SHIPPED_DIFFERENCES`].
#[test]
fn unmodified_text_overrides_compile_to_the_shipped_tables() {
    let Some(classic) = std::env::var_os("D2_SERVER_TEST_DATA") else {
        eprintln!("skipped: D2_SERVER_TEST_DATA is not set");
        return;
    };
    let classic = PathBuf::from(classic);
    let mut shipped = DataRoot::legacy(&classic).open(true).unwrap();
    let all: Vec<String> = crate::data_tables::source_files().collect();
    let mut sources = BTreeMap::new();
    for file in &all {
        if let Some(found) = shipped.read(&format!(r"data\global\excel\{file}")).unwrap() {
            sources.insert(file.clone(), found.bytes);
        }
    }
    eprintln!("{} of {} source tables in the archives", sources.len(), all.len());
    for overridden in [vec!["levels.txt".to_owned()], sources.keys().cloned().collect()] {
        let mods = TestDirectory::new();
        for file in &overridden {
            mods.write(&format!("data/global/excel/{file}"), &sources[file]);
        }
        let mut data = DataRoot::legacy(&classic).with_mod_dir(Some(mods.0.clone())).open(true).unwrap();
        let mut differ = Vec::new();
        for name in crate::data_tables::TABLES {
            let member = format!(r"data\global\excel\{name}.bin");
            let found = data.read(&member).unwrap_or_else(|error| panic!("{member}: {error}")).unwrap();
            assert_eq!(found.archive, COMPILED_ORIGIN, "{member}");
            assert!(data.is_shipped(&found.archive, "Patch_D2.mpq"), "{member}");
            let original = shipped.read(&member).unwrap().unwrap_or_else(|| panic!("no shipped {member}"));
            let file = format!("{name}.bin");
            let known = |at: usize| {
                SHIPPED_DIFFERENCES.contains(&(file.as_str(), at, found.bytes[at], original.bytes[at]))
            };
            let differing: Vec<usize> = (0..found.bytes.len().min(original.bytes.len()))
                .filter(|&at| found.bytes[at] != original.bytes[at] && !known(at))
                .collect();
            if found.bytes.len() != original.bytes.len() || !differing.is_empty() {
                differ.push(format!("{file}: {} vs {} bytes, first at {:?}", found.bytes.len(), original.bytes.len(), differing.first()));
            }
        }
        eprintln!("{} overridden: {} compiled tables, {} differ", overridden.len(), crate::data_tables::TABLES.len(), differ.len());
        assert!(differ.is_empty(), "{differ:#?}");
    }
}

/// Reads each installation named by `D2_SERVER_TEST_DATA_D2R_INSTALL` (one or more paths in the
/// platform's path list form) through its storage. Compare all members and conversion reports
/// with each extraction of the same build in `D2_SERVER_TEST_DATA_D2R`, regardless of list order.
#[test]
fn installed_storage_reads_what_its_extracted_files_hold() {
    let Some(roots) = std::env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL") else {
        eprintln!("skipped: D2_SERVER_TEST_DATA_D2R_INSTALL is not set");
        return;
    };
    let open = |root: &Path| DataRoot::new(DataKind::D2r, root).open(true).unwrap();
    let mut by_build: BTreeMap<_, Vec<_>> = BTreeMap::new();
    if let Some(paths) = std::env::var_os("D2_SERVER_TEST_DATA_D2R") {
        for path in std::env::split_paths(&paths).filter(|path| !path.as_os_str().is_empty()) {
            eprintln!("opening extraction {}", path.display());
            let mut source = open(&path);
            let build = source.data_build().unwrap().unwrap();
            by_build.entry(build).or_default().push((path, source));
        }
    }
    for root in std::env::split_paths(&roots).filter(|path| !path.as_os_str().is_empty()) {
        eprintln!("{}", root.display());
        let mut data = open(&root);
        let build = data.data_build().unwrap().unwrap();
        let extractions = by_build.entry(build).or_default();
        eprintln!("build {build}: {} matching extractions", extractions.len());
        let stats = data.read(r"data\global\excel\itemstatcost.txt").unwrap().unwrap();
        assert_eq!(stats.archive, "storage:data/global/excel/base/itemstatcost.txt");
        let sounds = data.read(r"data\global\excel\sounds.txt").unwrap().unwrap();
        assert_eq!(sounds.archive, "storage:data/global/excel/sounds.txt");
        let members = d2r::REPORTED_TABLES
            .iter()
            .chain(&["sounds"])
            .map(|table| format!(r"data\global\excel\{table}.txt"))
            .chain(OTHER_MEMBERS.iter().map(|member| (*member).to_owned()))
            .chain(["weapons", "levels", "skills"].iter().map(|table| format!(r"data\global\excel\{table}.bin")));
        for member in members {
            let stored = data.read(&member).unwrap_or_else(|error| panic!("{member}: {error}"));
            let stored = stored.unwrap_or_else(|| panic!("{member}: missing"));
            for (path, extracted) in extractions.iter_mut() {
                let found = extracted.read(&member).unwrap().unwrap();
                assert!(found.bytes == stored.bytes, "{}: {member}", path.display());
            }
        }
        assert!(data.read(r"data\global\excel\nosuchtable.txt").unwrap().is_none());
        assert!(data.read(r"data\global\tiles\nosuchtile.ds1").unwrap().is_none());
        assert!(matches!(data.read(r"data\..\global\animdata.d2"), Err(ArchiveError::InvalidMember { .. })));
        assert!(matches!(
            data.read_bounded(r"data\global\expfield.d2", 16),
            Err(ArchiveError::StorageRead { .. })
        ));
        for (path, extracted) in extractions {
            let counts = |report: &Report| -> BTreeMap<String, usize> {
                report.counts().iter().map(|(finding, count)| (format!("{finding:?}"), *count)).collect()
            };
            let mut stored = counts(data.later_report());
            let mut loose = counts(extracted.later_report());
            // An installation reads every table from its game-mode folder.
            stored.remove("SharedFolder");
            loose.remove("SharedFolder");
            assert_eq!(stored, loose, "{}", path.display());
        }
    }
}
