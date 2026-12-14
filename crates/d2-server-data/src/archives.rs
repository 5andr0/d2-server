use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use stormlib_rs::{HashTableEntry, MpqArchive, StormError, Tables, lookup_file_name};

const NEUTRAL_LOCALE: u16 = 0;

/// Independent classic game archives, ordered from highest to lowest priority.
#[derive(Debug)]
pub struct LegacyArchives {
    archives: Vec<OpenedArchive>,
    /// Decoded bytes of members already read through this handle. The archives are read-only
    /// and their tables are fixed after `open`, so a repeated read returns the same bytes
    /// without re-reading and decompressing the block. Each read checks archive priority and
    /// the size bound before using a cached decode.
    /// The cache lives as long as the handle; the world loaders drop theirs after loading.
    cache: HashMap<CacheKey, Vec<u8>>,
}

/// The selected archive and block, the block's declared size and flags, and the member name as
/// the MPQ hashes see it (ASCII upper case, `/` as `\`). The name is part of the key because an
/// encrypted block's key derives from the name, so two names sharing a block may decode
/// differently.
#[derive(Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    archive_index: usize,
    block_index: usize,
    file_size: u32,
    flags: u32,
    name: Box<[u8]>,
}

fn hashed_name(member: &str) -> Box<[u8]> {
    member
        .bytes()
        .map(|byte| if byte == b'/' { b'\\' } else { byte.to_ascii_uppercase() })
        .collect()
}

#[derive(Debug)]
struct OpenedArchive {
    name: String,
    archive: MpqArchive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveMember {
    /// Where the member came from: the filename on disk of the archive that supplied it, or,
    /// for a loose-file directory, its path under that directory with the on-disk spelling.
    pub archive: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum ArchiveError {
    Directory {
        path: PathBuf,
        source: io::Error,
    },
    Missing {
        path: PathBuf,
    },
    Ambiguous {
        first: PathBuf,
        second: PathBuf,
    },
    Open {
        path: PathBuf,
        source: StormError,
    },
    ReadLimit {
        path: PathBuf,
        member: String,
        declared_bytes: u32,
        max_decoded_bytes: u32,
    },
    Read {
        path: PathBuf,
        member: String,
        source: StormError,
    },
    /// The data layout cannot supply this member yet.
    Unsupported {
        member: String,
        reason: &'static str,
    },
    /// An installed storage that could not be opened.
    StorageOpen {
        path: PathBuf,
        source: casc_reader::Error,
    },
    /// A member of an installed storage that could not be read: its data is missing, damaged,
    /// larger than the read limit, or the installation changed since it was opened.
    StorageRead {
        path: PathBuf,
        member: String,
        source: casc_reader::Error,
    },
    /// A member name that is not a plain relative path.
    InvalidMember {
        member: String,
    },
    /// A loose-file member that could not be read.
    LooseRead {
        path: PathBuf,
        member: String,
        source: io::Error,
    },
    /// A loose-file member whose path is refused (a symbolic link, or a file where a
    /// directory is expected).
    LooseRefused {
        path: PathBuf,
        member: String,
        reason: &'static str,
    },
    /// A table whose rows need message or save fields wider than the classic tables give
    /// them, or that the classic table cannot size at all; each cell is described once.
    FieldWidth {
        member: String,
        cells: Vec<String>,
    },
    /// A table that lacks rows or columns the compatibility rules name; each is described once.
    MissingKeys {
        member: String,
        keys: Vec<String>,
    },
    /// A table or record file not in the shape the compatibility rules expect; each problem is
    /// described once.
    Layout {
        member: String,
        problems: Vec<String>,
    },
    /// A later build's data whose build the compatibility rules were not checked against.
    UnverifiedBuild {
        build: u32,
        verified: Vec<u32>,
    },
    /// The compiled tables could not be built from the text tables.
    Compile {
        member: String,
        source: Box<crate::data_tables::CompileError>,
    },
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directory { path, source } => {
                write!(
                    f,
                    "could not scan archive directory {}: {source}",
                    path.display()
                )
            }
            Self::Missing { path } => write!(f, "required archive is missing: {}", path.display()),
            Self::Ambiguous { first, second } => write!(
                f,
                "archive filenames differ only in case: {} and {}",
                first.display(),
                second.display(),
            ),
            Self::Open { path, source } => {
                write!(f, "could not open archive {}: {source}", path.display())
            }
            Self::ReadLimit {
                path,
                member,
                declared_bytes,
                max_decoded_bytes,
            } => write!(
                f,
                "could not read {member:?} from {}: declared size {declared_bytes} bytes exceeds the {max_decoded_bytes}-byte read limit",
                path.display()
            ),
            Self::Read { path, member, source } => {
                write!(f, "could not read {member:?} from {}: {source}", path.display())
            }
            Self::Unsupported { member, reason } => {
                write!(f, "cannot supply {member:?}: {reason}")
            }
            Self::StorageOpen { path, source } => {
                write!(f, "could not open the installed storage at {}: {source}", path.display())
            }
            Self::StorageRead { path, member, source } => {
                write!(f, "could not read {member:?} from the installed storage at {}: {source}", path.display())
            }
            Self::InvalidMember { member } => {
                write!(f, "member name {member:?} is not a plain relative path")
            }
            Self::LooseRead { path, member, source } => {
                write!(f, "could not read {member:?} from {}: {source}", path.display())
            }
            Self::LooseRefused { path, member, reason } => {
                write!(f, "refused {member:?}: {} {reason}", path.display())
            }
            Self::FieldWidth { member, cells } => {
                write!(f, "refused {member:?}: it needs fields wider than the classic tables give")?;
                for cell in cells {
                    write!(f, "\n  {cell}")?;
                }
                Ok(())
            }
            Self::MissingKeys { member, keys } => {
                write!(f, "refused {member:?}: it lacks rows or columns the compatibility rules name")?;
                for key in keys {
                    write!(f, "\n  {key}")?;
                }
                Ok(())
            }
            Self::Layout { member, problems } => {
                write!(f, "refused {member:?}: it is not in the shape the compatibility rules expect")?;
                for problem in problems {
                    write!(f, "\n  {problem}")?;
                }
                Ok(())
            }
            Self::UnverifiedBuild { build, verified } => {
                let verified: Vec<String> = verified.iter().map(u32::to_string).collect();
                write!(
                    f,
                    "the data is build {build}, which the compatibility rules were not checked against \
                     (they were checked against {}); --d2r-unverified-build converts it anyway",
                    verified.join(", ")
                )
            }
            Self::Compile { member, source } => {
                write!(f, "could not build {member:?}: the table compile stopped at {source}")
            }
        }
    }
}

impl Error for ArchiveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Directory { source, .. } | Self::LooseRead { source, .. } => Some(source),
            Self::Open { source, .. } | Self::Read { source, .. } => Some(source),
            Self::StorageOpen { source, .. } | Self::StorageRead { source, .. } => Some(source),
            Self::Missing { .. }
            | Self::Ambiguous { .. }
            | Self::ReadLimit { .. }
            | Self::Unsupported { .. }
            | Self::InvalidMember { .. }
            | Self::LooseRefused { .. }
            | Self::FieldWidth { .. }
            | Self::MissingKeys { .. }
            | Self::Layout { .. }
            | Self::UnverifiedBuild { .. } => None,
            Self::Compile { source, .. } => Some(source.as_ref()),
        }
    }
}

impl LegacyArchives {
    pub fn open(root: &Path, expansion: bool) -> Result<Self, ArchiveError> {
        let specs = [
            ("Patch_D2.mpq", false),
            ("d2exp.mpq", expansion),
            ("d2data.mpq", true),
        ];
        let mut paths: [Option<(String, PathBuf)>; 3] = [None, None, None];
        let scan_error = |source| ArchiveError::Directory {
            path: root.to_path_buf(),
            source,
        };
        for entry in fs::read_dir(root).map_err(scan_error)? {
            let entry = entry.map_err(scan_error)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Some(index) = specs
                .iter()
                .position(|(expected, _)| name.eq_ignore_ascii_case(expected))
            else {
                continue;
            };
            let path = entry.path();
            if let Some((_, first)) = &paths[index] {
                return Err(ArchiveError::Ambiguous {
                    first: first.clone(),
                    second: path,
                });
            }
            paths[index] = Some((name, path));
        }

        let mut archives = Vec::with_capacity(specs.len());
        for ((expected, required), entry) in specs.into_iter().zip(paths) {
            let Some((name, path)) = entry else {
                if required {
                    return Err(ArchiveError::Missing {
                        path: root.join(expected),
                    });
                }
                continue;
            };
            let archive =
                open_archive(&path).map_err(|source| ArchiveError::Open { path, source })?;
            archives.push(OpenedArchive { name, archive });
        }
        Ok(Self {
            archives,
            cache: HashMap::new(),
        })
    }

    pub fn read(&mut self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        self.read_bounded(member, u32::MAX)
    }

    /// Check the selected MPQ member's declared decoded size before decoding it.
    pub fn read_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        for (archive_index, OpenedArchive { name, archive }) in self.archives.iter_mut().enumerate() {
            let tables = &archive.tables;
            let Some(found) = lookup_file_name(&tables.hash_table, tables.block_table.len(), member)
            else {
                continue;
            };
            let block = tables.block_table[found.block_index];
            let expected = block.file_size;
            if expected > max_decoded_bytes {
                return Err(ArchiveError::ReadLimit {
                    path: archive.path.clone(),
                    member: member.to_owned(),
                    declared_bytes: expected,
                    max_decoded_bytes,
                });
            }
            let key = CacheKey {
                archive_index,
                block_index: found.block_index,
                file_size: expected,
                flags: block.flags.bits(),
                name: hashed_name(member),
            };
            if let Some(bytes) = self.cache.get(&key) {
                return Ok(Some(ArchiveMember {
                    archive: name.clone(),
                    bytes: bytes.clone(),
                }));
            }
            let decoded = archive.read_file_with_locale(member, NEUTRAL_LOCALE);
            let read_error = |source| ArchiveError::Read {
                path: archive.path.clone(),
                member: member.to_owned(),
                source,
            };
            let bytes = decoded.map_err(&read_error)?;
            if bytes.len() != expected as usize {
                return Err(read_error(StormError::FormatOwned {
                    message: format!(
                        "decoded length {} bytes does not match MPQ block size {expected} bytes",
                        bytes.len()
                    ),
                }));
            }
            self.cache.insert(key, bytes.clone());
            return Ok(Some(ArchiveMember {
                archive: name.clone(),
                bytes,
            }));
        }
        Ok(None)
    }
}

// The server searches with neutral locale and platform. The decoder otherwise accepts
// unrelated locales and ignores platform. Mark incompatible slots deleted in memory so
// both lookups see the same blocks and probes can still reach later entries.
fn prepare_member_lookup(tables: &mut Tables) -> Result<(), StormError> {
    for entry in &mut tables.hash_table {
        if entry.is_free() || entry.is_deleted() {
            continue;
        }
        // The member lookup skips out-of-range block indices, which would hide corruption.
        if entry.block_index as usize >= tables.block_table.len() {
            return Err(StormError::Bounds("hash entry block index out of range"));
        }
        if entry.locale != NEUTRAL_LOCALE || entry.platform != 0 {
            entry.block_index = HashTableEntry::BLOCK_INDEX_DELETED;
        }
    }
    Ok(())
}

fn open_archive(path: &Path) -> Result<MpqArchive, StormError> {
    if !fs::metadata(path)?.is_file() {
        return Err(StormError::InvalidInput("archive path is not a regular file"));
    }
    let mut archive = MpqArchive::open(path)?;
    prepare_member_lookup(&mut archive.tables)?;
    Ok(archive)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use stormlib_rs::{AddFileOptions, CreateOptions, MpqFileFlags};

    use super::*;

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            loop {
                let number = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "d2-server-archives-{}-{number}",
                    std::process::id(),
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("could not create {}: {error}", path.display()),
                }
            }
        }

        fn write_archive(&self, name: &str, members: &[(&str, &[u8])]) {
            let mut archive =
                MpqArchive::create(self.0.join(name), CreateOptions::default()).unwrap();
            for (member, bytes) in members {
                archive
                    .add_file_from_bytes(member, bytes, AddFileOptions::default())
                    .unwrap();
            }
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            if let Ok(entries) = fs::read_dir(&self.0) {
                for entry in entries.flatten() {
                    let _ = fs::remove_file(entry.path());
                }
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn honors_archive_priority_and_reports_the_on_disk_filename() {
        let root = TestDirectory::new();
        root.write_archive(
            "D2DATA.MPQ",
            &[
                ("data\\shared.bin", b"base shared"),
                ("data\\expansion.bin", b"base expansion"),
                ("data\\base.bin", b"base only"),
            ],
        );
        root.write_archive(
            "D2Exp.MpQ",
            &[
                ("data\\shared.bin", b"expansion shared"),
                ("data\\expansion.bin", b"expansion only"),
            ],
        );
        root.write_archive("PATCH_D2.MPQ", &[("data\\shared.bin", b"patch shared")]);

        let mut archives = LegacyArchives::open(&root.0, false).unwrap();
        let cases: [(&str, &str, &[u8]); 3] = [
            ("Data/SHARED.BIN", "PATCH_D2.MPQ", b"patch shared"),
            ("data\\expansion.bin", "D2Exp.MpQ", b"expansion only"),
            ("data\\base.bin", "D2DATA.MPQ", b"base only"),
        ];
        for (name, archive, bytes) in cases {
            let expected = Some(ArchiveMember {
                archive: archive.to_owned(),
                bytes: bytes.to_vec(),
            });
            assert_eq!(
                archives.read_bounded(name, bytes.len() as u32).unwrap(),
                expected
            );
            assert_eq!(archives.read(name).unwrap(), expected);
        }
        // The base member fits this bound. The selected patch member does not.
        assert!(matches!(
            archives.read_bounded("Data/SHARED.BIN", b"base shared".len() as u32),
            Err(ArchiveError::ReadLimit { path, member, declared_bytes, max_decoded_bytes })
                if path == root.0.join("PATCH_D2.MPQ")
                    && member == "Data/SHARED.BIN"
                    && declared_bytes == b"patch shared".len() as u32
                    && max_decoded_bytes == b"base shared".len() as u32
        ));
        assert_eq!(archives.read("data\\missing.bin").unwrap(), None);
        assert_eq!(archives.read_bounded("data\\missing.bin", 0).unwrap(), None);
    }

    #[test]
    fn repeated_reads_reuse_the_validated_decode_and_still_check_the_bound() {
        let root = TestDirectory::new();
        root.write_archive("d2data.mpq", &[("data\\base.bin", b"base only"), ("data\\other.bin", b"other")]);
        root.write_archive("Patch_D2.mpq", &[("data\\shared.bin", b"patch shared")]);
        let mut archives = LegacyArchives::open(&root.0, false).unwrap();
        let patch = Some(ArchiveMember { archive: "Patch_D2.mpq".into(), bytes: b"patch shared".to_vec() });

        // Spellings the MPQ hash treats as one name share one cache entry.
        assert_eq!(archives.read("data\\shared.bin").unwrap(), patch);
        assert_eq!(archives.read("DATA/Shared.BIN").unwrap(), patch);
        assert_eq!(archives.cache.len(), 1);
        // The declared-size bound is checked before the cache is consulted.
        assert!(matches!(
            archives.read_bounded("data/shared.bin", 4),
            Err(ArchiveError::ReadLimit { declared_bytes: 12, max_decoded_bytes: 4, .. })
        ));
        assert_eq!(archives.read("data\\base.bin").unwrap().unwrap().bytes, b"base only");
        assert_eq!(archives.read("data\\other.bin").unwrap().unwrap().bytes, b"other");
        assert_eq!(archives.cache.len(), 3);
        // A missing member and a failed decode are never cached.
        assert_eq!(archives.read("data\\missing.bin").unwrap(), None);
        let tables = &mut archives.archives[0].archive.tables;
        let member = lookup_file_name(&tables.hash_table, tables.block_table.len(), "data\\shared.bin").unwrap();
        tables.block_table[member.block_index].file_size += 1;
        assert!(matches!(archives.read("data\\shared.bin"), Err(ArchiveError::Read { .. })));
        assert_eq!(archives.cache.len(), 3);
        assert_eq!(&*hashed_name("data/a\\b.Bin"), b"DATA\\A\\B.BIN");
    }

    #[test]
    fn requires_base_and_requested_expansion_and_reports_bad_optional_patch() {
        let root = TestDirectory::new();
        assert!(matches!(
            LegacyArchives::open(&root.0, false),
            Err(ArchiveError::Missing { path }) if path == root.0.join("d2data.mpq")
        ));
        root.write_archive("d2data.mpq", &[]);
        assert!(LegacyArchives::open(&root.0, false).is_ok());
        assert!(matches!(
            LegacyArchives::open(&root.0, true),
            Err(ArchiveError::Missing { path }) if path == root.0.join("d2exp.mpq")
        ));
        root.write_archive("d2exp.mpq", &[]);
        assert!(LegacyArchives::open(&root.0, true).is_ok());

        let patch = root.0.join("patch_d2.mpq");
        fs::write(&patch, b"bad archive").unwrap();
        assert!(matches!(
            LegacyArchives::open(&root.0, true),
            Err(ArchiveError::Open { path, .. }) if path == patch
        ));
    }

    #[test]
    fn matched_but_unreadable_member_does_not_fall_through() {
        let root = TestDirectory::new();
        root.write_archive("d2data.mpq", &[("member", b"base")]);
        root.write_archive("Patch_D2.mpq", &[("member", b"patch")]);
        let mut archives = LegacyArchives::open(&root.0, false).unwrap();
        let tables = &mut archives.archives[0].archive.tables;
        let member =
            lookup_file_name(&tables.hash_table, tables.block_table.len(), "member").unwrap();
        let block = &mut tables.block_table[member.block_index];
        block.flags.remove(MpqFileFlags::EXISTS);
        assert!(matches!(
            archives.read("member"),
            Err(ArchiveError::Read { path, source: StormError::NotFound(_), .. })
                if path == root.0.join("Patch_D2.mpq")
        ));
    }

    #[test]
    fn rejects_short_decoded_member_without_using_the_lower_priority_copy() {
        let root = TestDirectory::new();
        root.write_archive("d2data.mpq", &[("member", b"base copy")]);
        let patch_path = root.0.join("Patch_D2.mpq");
        let mut patch = MpqArchive::create(&patch_path, CreateOptions::default()).unwrap();
        let payload = [0x42; 4097];
        patch
            .add_file_from_bytes(
                "member",
                &payload,
                AddFileOptions {
                    single_unit: false,
                    ..AddFileOptions::default()
                },
            )
            .unwrap();
        drop(patch);

        let mut archives = LegacyArchives::open(&root.0, false).unwrap();
        assert_eq!(
            archives.read("member").unwrap(),
            Some(ArchiveMember {
                archive: "Patch_D2.mpq".into(),
                bytes: payload.to_vec(),
            })
        );
        let tables = &mut archives.archives[0].archive.tables;
        let member =
            lookup_file_name(&tables.hash_table, tables.block_table.len(), "member").unwrap();
        tables.block_table[member.block_index].file_size += 1;
        let error = archives.read("member").unwrap_err();
        assert!(matches!(
            error,
            ArchiveError::Read {
                path,
                member,
                source: StormError::FormatOwned { message },
            } if path == patch_path && member == "member"
                && message == "decoded length 4097 bytes does not match MPQ block size 4098 bytes"
        ));
    }

    #[test]
    fn skips_other_locales_and_platforms_before_checking_the_member_limit() {
        let root = TestDirectory::new();
        let member = r"data\global\excel\levels.bin";
        root.write_archive("d2data.mpq", &[(member, b"base")]);
        for (name, locale, platform) in [("Patch_D2.mpq", 0x040c, 0), ("d2exp.mpq", 0, 1)] {
            let mut archive =
                MpqArchive::create(root.0.join(name), CreateOptions::default()).unwrap();
            archive
                .add_file_from_bytes(
                    member,
                    b"incompatible",
                    AddFileOptions {
                        locale,
                        platform,
                        ..AddFileOptions::default()
                    },
                )
                .unwrap();
        }

        let mut source = crate::data_source::DataRoot::legacy(&root.0)
            .open(true)
            .unwrap();
        let found = source.read_gameplay_bounded(member, 4).unwrap().unwrap();
        assert_eq!(found.archive, "d2data.mpq");
        assert_eq!(found.bytes, b"base");
        assert_eq!(source.read_gameplay(member).unwrap(), Some(found));
    }

    #[test]
    fn validates_the_selected_locale_size_across_wrap_and_stops_at_a_free_slot() {
        let root = TestDirectory::new();
        root.write_archive(
            "d2data.mpq",
            &[
                ("member", b"localized"),
                ("neutral_payload", b"neutral bytes"),
                ("other_payload", b"other"),
            ],
        );
        let mut archives = LegacyArchives::open(&root.0, false).unwrap();
        let tables = &mut archives.archives[0].archive.tables;
        let first =
            lookup_file_name(&tables.hash_table, tables.block_table.len(), "member").unwrap();
        let alternate = lookup_file_name(
            &tables.hash_table,
            tables.block_table.len(),
            "neutral_payload",
        )
        .unwrap();
        let other = lookup_file_name(
            &tables.hash_table,
            tables.block_table.len(),
            "other_payload",
        )
        .unwrap();
        let localized = HashTableEntry {
            locale: 0x040c,
            ..tables.hash_table[first.hash_index]
        };
        let neutral = HashTableEntry {
            locale: NEUTRAL_LOCALE,
            block_index: alternate.block_index as u32,
            ..localized
        };
        let other = HashTableEntry {
            platform: 1,
            block_index: other.block_index as u32,
            ..neutral
        };
        let deleted = HashTableEntry {
            block_index: HashTableEntry::BLOCK_INDEX_DELETED,
            ..neutral
        };
        let free = HashTableEntry {
            block_index: HashTableEntry::BLOCK_INDEX_FREE,
            ..neutral
        };

        // This member's hash starts at index 7 of an eight-entry table.
        tables.hash_table = vec![deleted; 8];
        tables.hash_table[7] = localized;
        tables.hash_table[0] = other;
        tables.hash_table[1] = neutral;
        prepare_member_lookup(tables).unwrap();
        assert!(matches!(
            archives.read_bounded("member", 12),
            Err(ArchiveError::ReadLimit { declared_bytes: 13, .. })
        ));
        assert_eq!(
            archives.read_bounded("member", 13).unwrap().unwrap().bytes,
            b"neutral bytes"
        );

        let tables = &mut archives.archives[0].archive.tables;
        tables.hash_table[0] = free;
        assert_eq!(archives.read("member").unwrap(), None);

        let hashes = &mut archives.archives[0].archive.tables.hash_table;
        hashes[0] = deleted;
        hashes[1] = deleted;
        assert_eq!(archives.read("member").unwrap(), None);
        assert_eq!(archives.read("absent").unwrap(), None);
    }

    #[test]
    fn rejects_ambiguous_names_on_case_sensitive_filesystems() {
        let root = TestDirectory::new();
        let first = root.0.join("d2data.mpq");
        let second = root.0.join("D2DATA.MPQ");
        fs::File::create_new(&first).unwrap();
        match fs::File::create_new(&second) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return,
            Err(error) => panic!("could not create {}: {error}", second.display()),
        }
        assert!(matches!(
            LegacyArchives::open(&root.0, false),
            Err(ArchiveError::Ambiguous { .. })
        ));
    }
}
