//! The game data a host loads: tables, maps, tiles and strings, read by member name.
//!
//! `legacy` reads the three classic MPQ archives
//! ([`LegacyArchives`]). `d2r` reads the files of a later game build: from its installed
//! storage ([`InstalledStorage`]) or from a directory holding its files in their loose layout
//! (`data/global/excel/base/*.txt`, `data/global/tiles/...`).
//!
//! For `d2r`, the host checks `data/global/dataversionbuild.txt` against the
//! supported builds by default. [`Converter`] applies [`d2_compat::LATER_BUILD`]
//! with [`Profile::CLASSIC`] for 1.14d compatibility. It adapts table columns,
//! restores classic animation timing and builds three string tables. A [`Report`]
//! records the changes. The installed `.bin` records have a different layout,
//! so [`crate::data_tables::compile_all`] rebuilds them from converted text.
//!
//! Native D2R reads the top-level Excel files of a supported build as shipped, including
//! its own binary record layouts. [`DataSource::read_gameplay`] instead obtains server records
//! through [`crate::data_tables::compile_native`] from top-level text, without compatibility rules.
//!
//! Any layout may take a table override directory in the same loose layout: a
//! `data/global/excel/NAME.txt` found there replaces the layout's own `NAME.txt`. Under the
//! legacy layout the compiled tables are then built from the archives' text tables and the
//! overrides; without an override the archives' compiled tables are returned unchanged.
//!
//! Raw readers go through [`DataSource::read`] or [`DataSource::read_bounded`] with the
//! member name the game uses (`data\global\excel\levels.bin`); the bytes come back with their
//! origin: the archive filename, the file's path under its directory, or `storage:` and its path
//! in the installed storage.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use d2_compat::{Converter, Profile, Refusal, Rules, StringTables};

use crate::archives::{ArchiveError, ArchiveMember, LegacyArchives};
use crate::data_tables::{self, CompileError, Diagnostic};

pub mod d2r;
mod discovery;
pub mod strings;

pub use d2_compat::{Finding, Note, Report};

/// Which layout a data directory holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DataKind {
    /// The classic MPQ archives `Patch_D2.mpq`, `d2exp.mpq` and `d2data.mpq`.
    #[default]
    Legacy,
    /// A later build's tables converted for a classic host.
    D2r,
    /// A supported D2R build's own data, selected separately from the classic layouts.
    D2rNative,
}

impl DataKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::D2r => "d2r",
            Self::D2rNative => "d2r-native",
        }
    }
}

impl fmt::Display for DataKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for DataKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "legacy" => Ok(Self::Legacy),
            "d2r" => Ok(Self::D2r),
            other => Err(format!("unknown data layout {other:?}: expected legacy or d2r")),
        }
    }
}

/// Where a host's data lives: the one value the command line, the realm configuration and the
/// world builders pass around. Each world builder opens its own [`DataSource`] from it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DataRoot {
    pub kind: DataKind,
    pub dir: PathBuf,
    /// The table override directory, in the loose layout.
    pub mod_dir: Option<PathBuf>,
    /// In the `d2r` layout, convert data of a build the compatibility rules were not checked
    /// against, with a warning in the report. The legacy layout does not use it.
    pub unverified_build: bool,
    /// In native D2R mode, read the Classic/Expansion (`data/global/excel/base/`) table bank
    /// instead of the top-level Reign of the Warlock bank (`data/global/excel/`).
    pub native_base: bool,
}

impl DataRoot {
    pub fn new(kind: DataKind, dir: impl Into<PathBuf>) -> Self {
        Self {
            kind,
            dir: dir.into(),
            mod_dir: None,
            unverified_build: false,
            native_base: false,
        }
    }

    pub fn legacy(dir: impl Into<PathBuf>) -> Self {
        Self::new(DataKind::Legacy, dir)
    }

    pub fn native_d2r(dir: impl Into<PathBuf>) -> Self {
        Self::new(DataKind::D2rNative, dir)
    }

    pub fn native_d2r_base(dir: impl Into<PathBuf>) -> Self {
        Self::native_d2r(dir).with_native_base(true)
    }

    pub fn is_native_d2r(&self) -> bool {
        self.kind == DataKind::D2rNative
    }

    pub fn is_native_base(&self) -> bool {
        self.kind == DataKind::D2rNative && self.native_base
    }

    pub fn with_native_base(mut self, native_base: bool) -> Self {
        self.native_base = self.kind == DataKind::D2rNative && native_base;
        self
    }

    /// Select the table bank matching a native v105 edition (`1` Classic and `2` Expansion use
    /// `excel/base/`; `3` Reign of the Warlock uses top-level `excel/`). Non-native roots are unchanged.
    pub fn for_native_edition(&self, edition: u8) -> Self {
        if self.is_native_d2r() {
            self.clone().with_native_base(edition != 3)
        } else {
            self.clone()
        }
    }

    pub fn with_mod_dir(mut self, mod_dir: Option<PathBuf>) -> Self {
        self.mod_dir = mod_dir;
        self
    }

    pub fn with_unverified_build(mut self, unverified_build: bool) -> Self {
        self.unverified_build = unverified_build;
        self
    }

    /// Open the data. `expansion` selects whether the legacy expansion archive is required;
    /// the later build always carries the expansion tables. A later build the compatibility
    /// rules were not checked against is refused here, unless [`DataRoot::unverified_build`].
    /// Native data always requires a supported build.
    pub fn open(&self, expansion: bool) -> Result<DataSource, ArchiveError> {
        let shared = self.shared_reads(expansion || self.kind != DataKind::Legacy);
        // A source of a sharing root takes a store another source of the root opened and
        // gave back, when one is free.
        let pooled = shared.as_ref().and_then(|shared| lock(&shared.stores).pop());
        let mut source = match pooled {
            Some(store) => DataSource::from_store(self.kind, store),
            None => match self.kind {
                DataKind::Legacy => DataSource::open_legacy(&self.dir, expansion)?,
                DataKind::D2r | DataKind::D2rNative => DataSource::from_store(self.kind, open_d2r_store(&self.dir)?),
            },
        }
        .with_unverified_build(self.unverified_build);
        if let Some(mod_dir) = &self.mod_dir {
            source = source.with_mod_dir(mod_dir)?;
        }
        source.native_base = self.is_native_base();
        source.shared = shared;
        source.data_build()?;
        Ok(source)
    }

    /// From now on, every source opened from this root shares what it reads and compiles with
    /// the others, for the life of the process: a host that opens its data once for each table
    /// set and each world reads, converts and compiles each file once. The data must not change
    /// while the process runs. Only the reads are shared; each source keeps its own report.
    /// A dropped source gives its opened store back for the next source of the root.
    pub fn share_reads(&self) {
        let mut roots = lock(&SHARED_ROOTS);
        if !roots.iter().any(|(root, _)| root == self) {
            roots.push((self.clone(), Default::default()));
        }
    }

    /// The shared reads of this root for one expansion flag of [`DataRoot::open`], when the
    /// root shares its reads.
    fn shared_reads(&self, expansion: bool) -> Option<Arc<SharedReads>> {
        lock(&SHARED_ROOTS)
            .iter()
            .find(|(root, _)| root == self)
            .map(|(_, shared)| Arc::clone(&shared[usize::from(expansion)]))
    }
}

/// What the sources of one shared data root read: each member by normalized name (`None`
/// where the data holds none) and the compiled tables. The stores no source holds wait
/// for the next source, so a root opens its archives or storage once per source in use.
#[derive(Debug, Default)]
struct SharedReads {
    members: Mutex<HashMap<String, Option<ArchiveMember>>>,
    compiled: Mutex<Option<Arc<CompiledTables>>>,
    stores: Mutex<Vec<Box<dyn MemberStore>>>,
}

/// The roots that share their reads ([`DataRoot::share_reads`]), each with one store per
/// expansion flag: the legacy layout opens other archives without the expansion.
static SHARED_ROOTS: Mutex<Vec<(DataRoot, [Arc<SharedReads>; 2])>> = Mutex::new(Vec::new());

/// The guarded value; no holder of these locks panics while it changes the value.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The file beside a character save that names the data layout the save was written under. A
/// save without one was written under the legacy layout. The two layouts give some saved
/// values different meanings (a hireling's type is a row of a table whose rows differ), so a
/// save is only loaded under its own layout.
pub fn save_layout_path(save: &Path) -> PathBuf {
    let mut path = save.as_os_str().to_owned();
    path.push(".layout");
    PathBuf::from(path)
}

/// The layout `save` was written under.
pub fn save_layout(save: &Path) -> io::Result<DataKind> {
    let path = save_layout_path(save);
    match fs::read_to_string(&path) {
        Ok(text) => text.trim().parse().map_err(|error: String| {
            io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", path.display()))
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A dangling link is an existing marker whose layout cannot be read.
            // Only a genuinely absent directory entry selects the legacy default.
            match fs::symlink_metadata(&path) {
                Err(missing) if missing.kind() == io::ErrorKind::NotFound => Ok(DataKind::Legacy),
                Err(other) => Err(other),
                Ok(_) => Err(io::Error::new(error.kind(), format!("{}: {error}", path.display()))),
            }
        }
        Err(error) => Err(error),
    }
}

/// Snapshot writers publish the marker before the save. An earlier layout check
/// can see a vacant path, so check again after retaining the bytes to be parsed.
pub fn read_save_with_layout(
    save: &Path,
    kind: DataKind,
    read: impl FnOnce() -> io::Result<Vec<u8>>,
) -> io::Result<Vec<u8>> {
    let bytes = read()?;
    check_save_layout(save, kind)?;
    Ok(bytes)
}

/// Refuse a save written under another layout than `kind`.
pub fn check_save_layout(save: &Path, kind: DataKind) -> io::Result<()> {
    let written = save_layout(save)?;
    if written == kind {
        return Ok(());
    }
    let hint = match kind {
        DataKind::D2r => format!(
            "; to load it under the d2r layout on purpose, write \"d2r\" to {}",
            save_layout_path(save).display()
        ),
        DataKind::Legacy | DataKind::D2rNative => String::new(),
    };
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} was written under the {written} data layout, not {kind}{hint}", save.display()),
    ))
}

/// One store of members: the legacy archives, a later build's storage, or a loose-file
/// directory. A store maps the game's member names (`data\global\excel\levels.txt`, any case,
/// `\` or `/`) to its own paths.
pub trait MemberStore: fmt::Debug + Send {
    /// Read `member`, refusing it before decoding when its decoded size exceeds
    /// `max_decoded_bytes`. A member the store does not hold is `Ok(None)`.
    fn read_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError>;
}

impl MemberStore for LegacyArchives {
    fn read_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        LegacyArchives::read_bounded(self, member, max_decoded_bytes)
    }
}

impl MemberStore for LooseDirectory {
    fn read_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        LooseDirectory::read_bounded(self, member, max_decoded_bytes)
    }
}

/// An opened data source: the layout's store and the optional table override directory.
#[derive(Debug)]
pub struct DataSource {
    kind: DataKind,
    store: Box<dyn MemberStore>,
    mods: Option<LooseDirectory>,
    /// The rules that convert the later build's files for a 1.14d host.
    rules: &'static Rules,
    /// Convert data of a build the rules were not checked against.
    unverified_build: bool,
    /// In native D2R mode, read Excel tables from `data/global/excel/base/`.
    native_base: bool,
    later: LaterFiles,
    /// The compiled tables, once built.
    compiled: Option<Arc<CompiledTables>>,
    /// The reads this source shares with the other sources of its root.
    shared: Option<Arc<SharedReads>>,
}

/// The later build's identity and any conversions for the classic host.
#[derive(Debug, Default)]
struct LaterFiles {
    /// The converter, once the build is known.
    converter: Option<Converter<'static>>,
    /// The build the data names, once validated.
    build: Option<u32>,
    /// Converted members in the host's layout, by normalized member name.
    members: HashMap<String, ArchiveMember>,
    /// Refused members by normalized member name, with why they were refused, so a member is
    /// checked and reported once.
    refused: HashMap<String, Refusal>,
    /// Where each text table was read from, by table name.
    origins: HashMap<String, String>,
    strings: Option<Arc<StringTables>>,
    /// The report before a converter exists.
    empty: Report,
}

/// The compiled tables built from the text tables.
#[derive(Debug)]
struct CompiledTables {
    /// Output files by lower-case name, such as `weapons.bin`.
    bins: HashMap<String, Vec<u8>>,
    notes: Vec<Diagnostic>,
    error: Option<CompileError>,
    /// Whether any input came from the override directory. Under the legacy layout it is known
    /// before the compile, which may stop at a table that neither holds.
    from_mods: bool,
}

const EXCEL: &str = r"data\global\excel\";
/// The animation data, whose records the rules give their classic timing.
pub const ANIMDATA: &str = r"data\global\animdata.d2";
/// The file that names the later build's data version.
const BUILD: &str = r"data\global\dataversionbuild.txt";
/// The folder of the later build's string files.
const STRING_FOLDER: &str = r"data\local\lng\strings\";
/// Where compiled tables built from text tables say they come from.
const COMPILED_ORIGIN: &str = "compiled from the text tables";
/// Put before the origin of each file read from the override directory.
const MOD_ORIGIN: &str = "mod:";

impl DataSource {
    pub fn open_legacy(root: &Path, expansion: bool) -> Result<Self, ArchiveError> {
        Ok(Self::from_store(
            DataKind::Legacy,
            Box::new(LegacyArchives::open(root, expansion)?),
        ))
    }

    /// Open a later build's data: its installed storage when `root` is an installation,
    /// otherwise a directory holding its files in the loose layout.
    pub fn open_d2r(root: &Path) -> Result<Self, ArchiveError> {
        Ok(Self::from_store(DataKind::D2r, open_d2r_store(root)?))
    }

    /// Open native D2R storage or loose files and verify the build before exposing any data.
    pub fn open_native_d2r(root: &Path) -> Result<Self, ArchiveError> {
        DataRoot::native_d2r(root).open(true)
    }

    /// Open native D2R storage or loose files against the Classic/Expansion (`excel/base/`) bank.
    pub fn open_native_d2r_base(root: &Path) -> Result<Self, ArchiveError> {
        DataRoot::native_d2r_base(root).open(true)
    }

    pub fn from_store(kind: DataKind, store: Box<dyn MemberStore>) -> Self {
        Self {
            kind,
            store,
            mods: None,
            rules: &d2_compat::LATER_BUILD,
            unverified_build: false,
            native_base: false,
            later: LaterFiles::default(),
            compiled: None,
            shared: None,
        }
    }

    // A reconfigured source no longer belongs to the root that opened it. Converted tables
    // can also depend on other tables, so discard the entire conversion and compilation.
    fn reset_tables(&mut self) {
        self.shared = None;
        self.compiled = None;
        if self.kind == DataKind::D2r {
            self.later = LaterFiles::default();
        }
    }

    /// Take `data/global/excel/*.txt` tables from `mod_dir` in place of the layout's own.
    pub fn with_mod_dir(mut self, mod_dir: &Path) -> Result<Self, ArchiveError> {
        self.mods = Some(LooseDirectory::open_with_layout(mod_dir, LooseLayout::Mod)?);
        self.reset_tables();
        Ok(self)
    }

    /// Convert the later build's files by `rules` in place of [`d2_compat::LATER_BUILD`].
    pub fn with_rules(mut self, rules: &'static Rules) -> Self {
        if self.kind == DataKind::D2r {
            self.reset_tables();
        }
        self.rules = rules;
        self
    }

    /// Convert data of a build the rules were not checked against, with a warning in the
    /// report.
    pub fn with_unverified_build(mut self, unverified_build: bool) -> Self {
        if self.kind == DataKind::D2r && self.unverified_build != unverified_build {
            self.reset_tables();
        }
        self.unverified_build = unverified_build;
        self
    }

    pub fn kind(&self) -> DataKind {
        self.kind
    }

    pub fn is_native_d2r(&self) -> bool {
        self.kind == DataKind::D2rNative
    }

    pub fn is_native_base(&self) -> bool {
        self.kind == DataKind::D2rNative && self.native_base
    }

    /// The build the later build's data names (`data/global/dataversionbuild.txt`); `None`
    /// under the legacy layout, which names none.
    pub fn data_build(&mut self) -> Result<Option<u32>, ArchiveError> {
        match self.kind {
            DataKind::Legacy => return Ok(None),
            DataKind::D2r => {
                self.converter()?;
            }
            DataKind::D2rNative => {
                if self.later.build.is_some() {
                    return Ok(self.later.build);
                }
                let build = self.read_build()?;
                if !matches!(build, 95032 | 93847) {
                    return Err(ArchiveError::Unsupported {
                        member: format!("{BUILD} (build {build})"),
                        reason: "native D2R requires build 95032 or 93847",
                    });
                }
                self.later.build = Some(build);
            }
        }
        Ok(self.later.build)
    }

    /// Whether the member read through this source from `origin` (its `archive` field) may stand
    /// in for the data a classic install keeps in `archive`. A compiled table built from the text
    /// tables counts under either layout once its compile succeeded, whether or not the override
    /// directory gave an input to it: the loaders that ask still check every row they use. Any
    /// other member must come, under the legacy layout, from that archive and, under the later
    /// layout, whose files are not split into archives, from the layout's own files, not the
    /// override directory.
    pub fn is_shipped(&self, origin: &str, archive: &str) -> bool {
        if origin == COMPILED_ORIGIN {
            return self.compiled.as_ref().is_some_and(|compiled| compiled.error.is_none());
        }
        match self.kind {
            DataKind::Legacy => origin.eq_ignore_ascii_case(archive),
            DataKind::D2r | DataKind::D2rNative => !origin.starts_with(MOD_ORIGIN),
        }
    }

    /// What converting the later build's files changed so far.
    pub fn later_report(&self) -> &Report {
        match &self.later.converter {
            Some(converter) => converter.report(),
            None => &self.later.empty,
        }
    }

    /// What the table compile noted, once a compiled table was built from the text tables.
    pub fn compile_notes(&self) -> &[Diagnostic] {
        self.compiled.as_ref().map_or(&[], |compiled| &compiled.notes)
    }

    pub fn read(&mut self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        self.read_bounded(member, u32::MAX)
    }

    /// Read a member for the server, using server record layouts for Excel binaries.
    pub fn read_gameplay(&mut self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        self.read_gameplay_bounded(member, u32::MAX)
    }

    /// Like [`Self::read_gameplay`], with a bound on the resulting member.
    pub fn read_gameplay_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        if self.is_native_d2r() && is_compiled_table(member) {
            self.compiled_table(member, max_decoded_bytes)
        } else {
            self.read_bounded(member, max_decoded_bytes)
        }
    }

    /// Read a member whose decoded size must not exceed `max_decoded_bytes`. The size is
    /// checked before the member is decoded or read; a member another source of a shared root
    /// read already is checked against the limit as read.
    pub fn read_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        // A caller can also supply a store directly, without opening a root.
        if self.is_native_d2r() && self.later.build.is_none() {
            self.data_build()?;
        }
        // Native raw members and gameplay records have separate caches.
        if self.uses_classic_compiler() && is_compiled_table(member) {
            return self.compiled_table(member, max_decoded_bytes);
        }
        let (Some(shared), Ok(key)) = (self.shared.clone(), cache_key(member)) else {
            return self.read_own(member, max_decoded_bytes);
        };
        if let Some(found) = lock(&shared.members).get(&key) {
            return found.clone().map(|found| bounded(member, found, max_decoded_bytes)).transpose();
        }
        let found = self.read_own(member, max_decoded_bytes)?;
        lock(&shared.members).insert(key, found.clone());
        Ok(found)
    }

    /// [`DataSource::read_bounded`] from this source's own store, override directory and
    /// conversions.
    fn read_own(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        if self.kind == DataKind::D2r {
            let converted = if is_text_table(member) {
                self.later_table(member)?
            } else if same_member(member, ANIMDATA) {
                self.later_animdata(member)?
            } else if let Some(index) = strings::STRING_MEMBERS.iter().position(|name| same_member(member, name)) {
                self.later_strings(member, index)?
            } else {
                return self.store.read_bounded(member, max_decoded_bytes);
            };
            let converted = converted.map(|mut found| {
                let (bytes, modified) = crate::mods::apply_table_and_asset_hooks(member, found.bytes, is_text_table(member));
                found.bytes = bytes;
                if modified {
                    found.archive = format!("{MOD_ORIGIN}:hooks");
                }
                found
            });
            return converted.map(|found| bounded(member, found, max_decoded_bytes)).transpose();
        }
        let base_member = self.is_native_base().then(|| map_native_base_member(member)).flatten();
        let store_member = base_member.as_deref().unwrap_or(member);
        let found = if is_text_table(store_member)
            && let Some(mods) = &mut self.mods
            && let Some(found) = mods.read_bounded(store_member, max_decoded_bytes)?
        {
            Some(found)
        } else {
            self.store.read_bounded(store_member, max_decoded_bytes)?
        };
        found
            .map(|mut found| {
                let (bytes, modified) =
                    crate::mods::apply_table_and_asset_hooks(store_member, found.bytes, is_text_table(store_member));
                found.bytes = bytes;
                if modified {
                    found.archive = format!("{MOD_ORIGIN}:hooks");
                }
                bounded(member, found, max_decoded_bytes)
            })
            .transpose()
    }

    /// Build identity always comes from the store, never from an override.
    fn read_build(&mut self) -> Result<u32, ArchiveError> {
        let Some(found) = self.store.read(BUILD)? else {
            return Err(ArchiveError::MissingKeys {
                member: BUILD.to_owned(),
                keys: vec!["the data names no build".to_owned()],
            });
        };
        let text = String::from_utf8_lossy(&found.bytes);
        text.trim_start_matches('\u{feff}').trim().parse::<u32>().map_err(|_| ArchiveError::Layout {
            member: BUILD.to_owned(),
            problems: vec![format!("{:?} is not a build number", text.trim())],
        })
    }

    /// The converter for the later build's data, made once its build is read: refused when
    /// the data names no build, or one the rules were not checked against and
    /// [`DataSource::with_unverified_build`] was not given.
    pub fn converter(&mut self) -> Result<&mut Converter<'static>, ArchiveError> {
        if self.is_native_d2r() {
            return Err(ArchiveError::Unsupported {
                member: BUILD.to_owned(),
                reason: "native D2R data has no classic converter",
            });
        }
        if self.later.converter.is_none() {
            let build = self.read_build()?;
            let converter = Converter::new(self.rules, Profile::CLASSIC, build, self.unverified_build)
                .map_err(|refusal| refusal_error(BUILD, refusal))?;
            self.later.converter = Some(converter);
            self.later.build = Some(build);
        }
        Ok(self.later.converter.as_mut().expect("made above"))
    }

    /// A member converted once: from the cache, or refused again for the reason it was
    /// refused.
    fn cached(&self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        let key = cache_key(member)?;
        if let Some(refusal) = self.later.refused.get(&key) {
            return Err(refusal_error(member, refusal.clone()));
        }
        Ok(self.later.members.get(&key).cloned())
    }

    /// Keep a converted member, or its refusal.
    fn keep(&mut self, member: &str, converted: Result<ArchiveMember, Refusal>) -> Result<Option<ArchiveMember>, ArchiveError> {
        let key = cache_key(member)?;
        match converted {
            Ok(found) => {
                self.later.members.insert(key, found.clone());
                Ok(Some(found))
            }
            Err(refusal) => {
                self.later.refused.insert(key, refusal.clone());
                Err(refusal_error(member, refusal))
            }
        }
    }

    /// A text table of the later build as the host uses it: read from the override directory,
    /// the game-mode folder or the shared folder (or built by the rules when the build lacks
    /// it), converted, and given the host's column names.
    fn later_table(&mut self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        if let Some(found) = self.cached(member)? {
            return Ok(Some(found));
        }
        let name = d2r::table_name(member).unwrap_or_default();
        self.converter()?;
        let mut failure = None;
        let mut shared = Vec::new();
        let (store, mods, origins) = (&mut self.store, &mut self.mods, &mut self.later.origins);
        let mut source = |table: &str| {
            if failure.is_some() {
                return None;
            }
            match later_source(store, mods, &format!("{EXCEL}{table}.txt")) {
                Ok(Some((found, in_shared_folder))) => {
                    if in_shared_folder {
                        shared.push(table.to_owned());
                    }
                    origins.insert(table.to_owned(), found.archive);
                    Some(found.bytes)
                }
                Ok(None) => None,
                Err(error) => {
                    failure = Some(error);
                    None
                }
            }
        };
        let converter = self.later.converter.as_mut().expect("made above");
        let converted = converter.host_table(&name, &mut source);
        for table in shared {
            d2r::note_shared_folder(converter.report_mut(), &table);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let converted = match converted {
            Ok(Some(table)) => table,
            Ok(None) => return Ok(None),
            Err(refusal) => return self.keep(member, Err(refusal)),
        };
        let archive = self.later.origins.get(&name).cloned().unwrap_or_else(|| "compatibility rules".to_owned());
        let found = ArchiveMember {
            archive,
            bytes: converted.to_bytes(),
        };
        self.keep(member, Ok(found))
    }

    /// The later build's animation data with the timing the rules give its records.
    fn later_animdata(&mut self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        if let Some(found) = self.cached(member)? {
            return Ok(Some(found));
        }
        let Some(mut found) = self.store.read(member)? else {
            return Ok(None);
        };
        let converted = self.converter()?.animdata(&mut found.bytes).map(|()| found);
        self.keep(member, converted)
    }

    /// Prepare an owned key resolver so the compiler can read tables from this source during lookup.
    pub fn load_strings(&mut self) -> Result<strings::StringIds, ArchiveError> {
        if self.is_native_d2r() {
            self.data_build()?;
            return strings::StringIds::native(|member| {
                if let Some(mods) = self.mods.as_mut()
                    && let Some(found) = mods.read(member)?
                {
                    return Ok(Some(found.bytes));
                }
                Ok(self.read(member)?.map(|found| found.bytes))
            });
        }
        strings::StringIds::classic(|member| Ok(self.read(member)?.map(|found| found.bytes)))
    }

    /// One of the classic string tables, `index` in [`strings::STRING_MEMBERS`], built from
    /// the later build's string files.
    fn later_strings(&mut self, member: &str, index: usize) -> Result<Option<ArchiveMember>, ArchiveError> {
        if let Some(found) = self.cached(member)? {
            return Ok(Some(found));
        }
        let tables = match &self.later.strings {
            Some(tables) => tables.clone(),
            None => {
                let mut files = Vec::new();
                for file in self.rules.strings.files {
                    if let Some(found) = self.store.read(&format!("{STRING_FOLDER}{file}"))? {
                        files.push((*file, found.bytes));
                    }
                }
                let files: Vec<(&str, &[u8])> = files.iter().map(|(file, bytes)| (*file, &bytes[..])).collect();
                match self.converter()?.strings(&files) {
                    Ok(tables) => {
                        let tables = Arc::new(tables);
                        self.later.strings = Some(tables.clone());
                        tables
                    }
                    Err(refusal) => return self.keep(member, Err(refusal)),
                }
            }
        };
        let bytes = match index {
            0 => tables.base.clone(),
            1 => tables.expansion.clone(),
            _ => tables.patch.clone(),
        };
        let found = ArchiveMember {
            archive: "string files".to_owned(),
            bytes,
        };
        self.keep(member, Ok(found))
    }

    fn uses_classic_compiler(&self) -> bool {
        match self.kind {
            DataKind::Legacy => self.mods.is_some() || crate::mods::has_table_or_asset_hooks(),
            DataKind::D2r => true,
            DataKind::D2rNative => false,
        }
    }

    /// A compiled table (`data\global\excel\NAME.bin`): its record count and fixed-size
    /// records. The legacy layout returns the archives' compiled tables unless an override
    /// directory holds a text table. Both D2R layouts compile the entire bank on first use
    /// because tables index one another. Native D2R uses top-level text and native lookups.
    /// Use [`Self::read`] to obtain an original native binary.
    pub fn compiled_table(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        if self.is_native_d2r() {
            self.data_build()?;
        } else if !self.uses_classic_compiler() {
            return self.store.read_bounded(member, max_decoded_bytes);
        }
        self.compile()?;
        let compiled = self.compiled.as_ref().expect("compiled above");
        if self.kind == DataKind::Legacy && !compiled.from_mods {
            return self.store.read_bounded(member, max_decoded_bytes);
        }
        if let Some(error) = &compiled.error {
            return Err(ArchiveError::Compile {
                member: member.to_owned(),
                source: Box::new(error.clone()),
            });
        }
        let file = member.rsplit(['\\', '/']).next().unwrap_or_default().to_ascii_lowercase();
        compiled
            .bins
            .get(&file)
            .map(|bytes| {
                let found = ArchiveMember {
                    archive: COMPILED_ORIGIN.to_owned(),
                    bytes: bytes.clone(),
                };
                bounded(member, found, max_decoded_bytes)
            })
            .transpose()
    }

    /// Build every compiled table from the text tables, once. A text table the rules refuse
    /// stops the build with that refusal; it is built again on the next request.
    fn compile(&mut self) -> Result<(), ArchiveError> {
        if self.compiled.is_some() {
            return Ok(());
        }
        let Some(shared) = self.shared.clone() else {
            self.compiled = Some(self.compile_own()?);
            return Ok(());
        };
        // One source of a shared root compiles; the others that need the tables meanwhile wait
        // for its result instead of compiling them again.
        let mut kept = lock(&shared.compiled);
        let compiled = match &*kept {
            Some(compiled) => Arc::clone(compiled),
            None => {
                let compiled = self.compile_own()?;
                *kept = Some(Arc::clone(&compiled));
                compiled
            }
        };
        drop(kept);
        self.compiled = Some(compiled);
        Ok(())
    }

    /// [`DataSource::compile`] from this source's own reads.
    fn compile_own(&mut self) -> Result<Arc<CompiledTables>, ArchiveError> {
        let strings = self.load_strings()?;
        let native = self.is_native_d2r();
        // Whether the override directory holds a text table is known before the compile, which
        // may stop at a table that neither holds.
        let mut legacy_override = false;
        if self.kind == DataKind::Legacy
            && let Some(mods) = self.mods.as_mut()
        {
            for file in data_tables::source_files() {
                if mods.read(&format!("{EXCEL}{file}"))?.is_some() {
                    legacy_override = true;
                    break;
                }
            }
        }
        let is_legacy = self.kind == DataKind::Legacy;
        let has_mod_hooks = crate::mods::has_table_or_asset_hooks();
        let mut used_mods = false;
        let mut failure = None;
        let mut source = |file: &str| {
            if failure.is_some() {
                return None;
            }
            let text = format!("{EXCEL}{file}");
            // Both later layouts use only source text. The compatibility compiler also
            // probes the override directory for conflicting replacement files.
            let found = match self.kind {
                DataKind::D2rNative => self.read(&text),
                DataKind::D2r if is_text_table(&text) => self.read(&text),
                DataKind::D2r => self.mods.as_mut().map(|mods| mods.read(&text)).transpose().map(Option::flatten),
                DataKind::Legacy => {
                    let base = match self.mods.as_mut().map(|mods| mods.read(&text)).transpose() {
                        Ok(Some(Some(found))) => Ok(Some(found)),
                        Ok(_) => self.store.read(&text),
                        Err(error) => Err(error),
                    };
                    base.map(|opt| {
                        opt.map(|mut found| {
                            if has_mod_hooks {
                                let (bytes, modified) =
                                    crate::mods::apply_table_and_asset_hooks(&text, found.bytes, is_text_table(&text));
                                found.bytes = bytes;
                                if modified {
                                    found.archive = format!("{MOD_ORIGIN}:hooks");
                                }
                            }
                            found
                        })
                    })
                }
            };
            match found {
                Ok(found) => found.map(|found| {
                    used_mods |= found.archive.starts_with(MOD_ORIGIN);
                    found.bytes
                }),
                Err(error) => {
                    failure = Some(error);
                    None
                }
            }
        };
        let compiled = strings.with_lookup(|lookup| {
            if native {
                data_tables::compile_native(&mut source, lookup)
            } else if legacy_override || (is_legacy && has_mod_hooks) {
                data_tables::compile_legacy_overrides(&mut source, lookup)
            } else {
                data_tables::compile_all(&mut source, lookup)
            }
        })?;
        if let Some(error) = failure {
            return Err(error);
        }
        let compiled = Arc::new(CompiledTables {
            bins: compiled.bins.into_iter().map(|(name, bytes)| (name.to_ascii_lowercase(), bytes)).collect(),
            notes: compiled.notes,
            error: compiled.error,
            from_mods: legacy_override || used_mods,
        });
        Ok(compiled)
    }
}

impl Drop for DataSource {
    /// Give the opened store back to the shared root for its next source.
    fn drop(&mut self) {
        if let Some(shared) = &self.shared {
            let store = std::mem::replace(&mut self.store, Box::new(NoMembers));
            lock(&shared.stores).push(store);
        }
    }
}

/// The store of a source that gave its own back: it holds no member.
#[derive(Debug)]
struct NoMembers;

impl MemberStore for NoMembers {
    fn read_bounded(&mut self, _member: &str, _max_decoded_bytes: u32) -> Result<Option<ArchiveMember>, ArchiveError> {
        Ok(None)
    }
}

impl dyn MemberStore {
    fn read(&mut self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        self.read_bounded(member, u32::MAX)
    }
}

/// The later build's text table `member` as shipped: an override first, then the game-mode
/// folder, then the shared folder; with whether it came from the shared folder.
fn later_source(
    store: &mut Box<dyn MemberStore>,
    mods: &mut Option<LooseDirectory>,
    member: &str,
) -> Result<Option<(ArchiveMember, bool)>, ArchiveError> {
    if let Some(mods) = mods
        && let Some(found) = mods.read(member)?
    {
        return Ok(Some((found, false)));
    }
    if let Some(folder) = d2r::table_member(member) {
        if let Some(mods) = mods
            && let Some(found) = mods.read(&folder)?
        {
            return Ok(Some((found, false)));
        }
        if let Some(found) = store.read(&folder)? {
            return Ok(Some((found, false)));
        }
    }
    Ok(store.read(member)?.map(|found| (found, true)))
}

/// An installation of the later build keeps its files in an indexed storage, marked by the
/// `.build.info` file at its root.
fn is_installed_storage(root: &Path) -> bool {
    fs::symlink_metadata(root.join(".build.info")).is_ok_and(|metadata| metadata.is_file())
}

fn open_d2r_store(root: &Path) -> Result<Box<dyn MemberStore>, ArchiveError> {
    if is_installed_storage(root) {
        open_storage(root)
    } else {
        Ok(Box::new(LooseDirectory::open(root)?))
    }
}

/// Open the installed storage of the later build. Its tables are read once, when a world is
/// loaded, so every file body is checked against its keys. The sources of one installation
/// share its opened storage while any of them holds it: its reads take `&self`, and opening
/// it reads every index of the installation.
fn open_storage(root: &Path) -> Result<Box<dyn MemberStore>, ArchiveError> {
    static OPENED: Mutex<Vec<(PathBuf, Weak<casc_reader::Storage>)>> = Mutex::new(Vec::new());
    let mut opened = lock(&OPENED);
    opened.retain(|(_, storage)| storage.strong_count() > 0);
    let shared = opened
        .iter()
        .find(|(path, _)| path == root)
        .and_then(|(_, storage)| storage.upgrade());
    let storage = match shared {
        Some(storage) => storage,
        None => {
            let options = casc_reader::Options {
                verify: true,
                ..casc_reader::Options::default()
            };
            let storage = casc_reader::Storage::open_with(root, options).map_err(|source| {
                ArchiveError::StorageOpen {
                    path: root.to_path_buf(),
                    source,
                }
            })?;
            let storage = Arc::new(storage);
            opened.push((root.to_path_buf(), Arc::downgrade(&storage)));
            storage
        }
    };
    Ok(Box::new(InstalledStorage {
        root: root.to_path_buf(),
        storage,
    }))
}

/// The installed storage of a later build: its files by their path in the storage, matched
/// regardless of case and separator. Only native D2R uses its compiled tables.
pub struct InstalledStorage {
    root: PathBuf,
    storage: Arc<casc_reader::Storage>,
}

impl fmt::Debug for InstalledStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstalledStorage")
            .field("root", &self.root)
            .field("version", &self.storage.version())
            .finish()
    }
}

impl MemberStore for InstalledStorage {
    fn read_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        let path = member_components(member)?.join("/");
        let limit = usize::try_from(max_decoded_bytes).unwrap_or(usize::MAX);
        match self.storage.read_bounded(&path, limit) {
            Ok(bytes) => Ok(Some(ArchiveMember {
                archive: format!("storage:{path}"),
                bytes,
            })),
            Err(casc_reader::Error::NotFound(_)) => Ok(None),
            Err(source) => Err(ArchiveError::StorageRead {
                path: self.root.clone(),
                member: member.to_owned(),
                source,
            }),
        }
    }
}

/// The error for a member the compatibility rules refuse.
fn refusal_error(member: &str, refusal: Refusal) -> ArchiveError {
    let member = member.to_owned();
    match refusal {
        Refusal::FieldWidth(cells) => ArchiveError::FieldWidth { member, cells },
        Refusal::MissingKeys(keys) => ArchiveError::MissingKeys { member, keys },
        Refusal::Layout(problems) => ArchiveError::Layout { member, problems },
        Refusal::UnverifiedBuild { build, verified } => ArchiveError::UnverifiedBuild { build, verified },
    }
}

/// Whether two member names name the same file, regardless of case and separator.
fn same_member(member: &str, other: &str) -> bool {
    member.len() == other.len()
        && member.bytes().zip(other.bytes()).all(|(left, right)| {
            left.eq_ignore_ascii_case(&right) || (matches!(left, b'\\' | b'/') && matches!(right, b'\\' | b'/'))
        })
}

/// A `.bin` member under `data\global\excel` is a compiled table.
fn is_compiled_table(member: &str) -> bool {
    is_excel_member(member, "bin")
}

/// A `.txt` member under `data\global\excel` is a text table.
fn is_text_table(member: &str) -> bool {
    is_excel_member(member, "txt")
}

/// `member` is a file directly under `data\global\excel` with extension `wanted`.
fn is_excel_member(member: &str, wanted: &str) -> bool {
    let mut components = member.rsplit(['\\', '/']);
    let file = components.next();
    let excel = [components.next(), components.next(), components.next()];
    file.and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(wanted))
        && excel.iter().zip(["excel", "global", "data"]).all(|(component, expected)| {
            component.is_some_and(|component| component.eq_ignore_ascii_case(expected))
        })
        && components.next().is_none()
}

/// Rewrite a top-level `data/global/excel/<file>` path to `data\global\excel\base\<file>` for
/// Classic/Expansion native D2R sessions. Nested paths (including `base/...`) stay unchanged.
fn map_native_base_member(member: &str) -> Option<String> {
    let normalized = member.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    let rest = lower.strip_prefix("data/global/excel/")?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    let start = normalized.len() - rest.len();
    Some(format!(r"data\global\excel\base\{}", &normalized[start..]))
}

/// `table`, refused when it exceeds `max_decoded_bytes`.
fn bounded(member: &str, table: ArchiveMember, max_decoded_bytes: u32) -> Result<ArchiveMember, ArchiveError> {
    if table.bytes.len() as u64 > u64::from(max_decoded_bytes) {
        return Err(ArchiveError::ReadLimit {
            path: PathBuf::from(&table.archive),
            member: member.to_owned(),
            declared_bytes: u32::try_from(table.bytes.len()).unwrap_or(u32::MAX),
            max_decoded_bytes,
        });
    }
    Ok(table)
}

#[derive(Clone, Copy, Debug)]
enum LooseLayout {
    Data,
    Mod,
    FlatMod,
}

/// A directory in the loose-file layout, read with case-insensitive member names.
///
/// The tree is treated as read-only and fixed after `open`, like the archives: directory
/// listings and file contents are kept once read. A member name is a relative path whose
/// components are separated by `\` or `/`; names that are empty, absolute, contain `.`, `..`,
/// a drive or stream separator, or reach a symbolic link are refused.
#[derive(Debug)]
pub struct LooseDirectory {
    root: PathBuf,
    layout: LooseLayout,
    /// Listings of directories already searched: lower-case name to the name on disk.
    listings: HashMap<PathBuf, HashMap<String, String>>,
    /// Members already read, by lower-case relative path, with their path on disk.
    cache: HashMap<String, (PathBuf, ArchiveMember)>,
}

impl LooseDirectory {
    pub fn open(root: &Path) -> Result<Self, ArchiveError> {
        Self::open_with_layout(root, LooseLayout::Data)
    }

    fn open_with_layout(root: &Path, layout: LooseLayout) -> Result<Self, ArchiveError> {
        let directory_error = |source| ArchiveError::Directory {
            path: root.to_path_buf(),
            source,
        };
        let root = fs::canonicalize(root).map_err(directory_error)?;
        if !fs::metadata(&root).map_err(directory_error)?.is_dir() {
            return Err(directory_error(io::Error::new(
                io::ErrorKind::InvalidInput,
                "data path is not a directory",
            )));
        }
        let mut directory = Self {
            root,
            layout,
            listings: HashMap::new(),
            cache: HashMap::new(),
        };
        // Select one layout for the whole tree. A loose mod must never pick up
        // unrelated text files alongside its data directory.
        if directory.resolve("data")?.is_none() {
            if !matches!(layout, LooseLayout::Mod) || !directory.has_flat_table()? {
                return Err(ArchiveError::Missing {
                    path: directory.root.join("data"),
                });
            }
            directory.layout = LooseLayout::FlatMod;
        }
        Ok(directory)
    }

    fn has_flat_table(&self) -> Result<bool, ArchiveError> {
        // Resolving "data" has already checked the root listing for ambiguous names.
        for (key, name) in &self.listings[&self.root] {
            if !key.ends_with(".txt") || key == ".txt" || name.contains(['\\', ':']) {
                continue;
            }
            let path = self.root.join(name);
            let metadata = fs::symlink_metadata(&path).map_err(|source| ArchiveError::Directory {
                path,
                source,
            })?;
            if metadata.is_file() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn read(&mut self, member: &str) -> Result<Option<ArchiveMember>, ArchiveError> {
        self.read_bounded(member, u32::MAX)
    }

    pub fn read_bounded(
        &mut self,
        member: &str,
        max_decoded_bytes: u32,
    ) -> Result<Option<ArchiveMember>, ArchiveError> {
        let key = cache_key(member)?;
        if let Some((path, cached)) = self.cache.get(&key) {
            if cached.bytes.len() as u64 > u64::from(max_decoded_bytes) {
                return Err(ArchiveError::ReadLimit {
                    path: path.clone(),
                    member: member.to_owned(),
                    declared_bytes: u32::try_from(cached.bytes.len()).unwrap_or(u32::MAX),
                    max_decoded_bytes,
                });
            }
            return Ok(Some(cached.clone()));
        }
        let Some((path, relative)) = self.resolve(member)? else {
            return Ok(None);
        };
        let read_error = |source| ArchiveError::LooseRead {
            path: path.clone(),
            member: member.to_owned(),
            source,
        };
        let mut file = fs::File::open(&path).map_err(read_error)?;
        let metadata = file.metadata().map_err(read_error)?;
        if !metadata.is_file() {
            return Err(read_error(io::Error::new(
                io::ErrorKind::InvalidInput,
                "member is not a regular file",
            )));
        }
        let declared = metadata.len();
        if declared > u64::from(max_decoded_bytes) {
            return Err(ArchiveError::ReadLimit {
                path,
                member: member.to_owned(),
                declared_bytes: u32::try_from(declared).unwrap_or(u32::MAX),
                max_decoded_bytes,
            });
        }
        let mut bytes = Vec::with_capacity(declared as usize);
        // One byte past the declared size shows a file that grew after the size check.
        file.by_ref()
            .take(declared + 1)
            .read_to_end(&mut bytes)
            .map_err(read_error)?;
        if bytes.len() as u64 != declared {
            return Err(read_error(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "read {} bytes but the file size is {declared} bytes",
                    bytes.len()
                ),
            )));
        }
        let found = ArchiveMember {
            archive: match self.layout {
                LooseLayout::Data => relative,
                LooseLayout::Mod | LooseLayout::FlatMod => format!("{MOD_ORIGIN}{relative}"),
            },
            bytes,
        };
        self.cache.insert(key, (path, found.clone()));
        Ok(Some(found))
    }

    /// Find a member on disk: its path and its relative name with the on-disk spelling.
    fn resolve(&mut self, member: &str) -> Result<Option<(PathBuf, String)>, ArchiveError> {
        let components = member_components(member)?;
        // Validate the entire member before mapping a direct Excel text table to its filename.
        let components = match self.layout {
            LooseLayout::FlatMod if is_text_table(member) => &components[3..],
            LooseLayout::FlatMod => return Ok(None),
            _ => &components[..],
        };
        let mut path = self.root.clone();
        let mut relative = String::new();
        for (index, component) in components.iter().enumerate() {
            let last = index + 1 == components.len();
            let Some(name) = self.find_entry(&path, component)? else {
                return Ok(None);
            };
            path.push(&name);
            if !relative.is_empty() {
                relative.push('/');
            }
            relative.push_str(&name);
            let metadata = fs::symlink_metadata(&path).map_err(|source| ArchiveError::LooseRead {
                path: path.clone(),
                member: member.to_owned(),
                source,
            })?;
            let file_type = metadata.file_type();
            let refused = if file_type.is_symlink() {
                Some("is a symbolic link")
            } else if !last && !file_type.is_dir() {
                Some("is not a directory")
            } else {
                None
            };
            if let Some(reason) = refused {
                return Err(ArchiveError::LooseRefused {
                    path,
                    member: member.to_owned(),
                    reason,
                });
            }
        }
        Ok(Some((path, relative)))
    }

    /// The on-disk name in `directory` that matches `component` without regard to ASCII case.
    fn find_entry(&mut self, directory: &Path, component: &str) -> Result<Option<String>, ArchiveError> {
        if !self.listings.contains_key(directory) {
            let scan_error = |source| ArchiveError::Directory {
                path: directory.to_path_buf(),
                source,
            };
            let mut listing = HashMap::new();
            for entry in fs::read_dir(directory).map_err(scan_error)? {
                let entry = entry.map_err(scan_error)?;
                // Names that are not UTF-8 cannot match a member name.
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if let Some(first) = listing.insert(name.to_ascii_lowercase(), name.clone()) {
                    return Err(ArchiveError::Ambiguous {
                        first: directory.join(first),
                        second: directory.join(name),
                    });
                }
            }
            self.listings.insert(directory.to_path_buf(), listing);
        }
        Ok(self.listings[directory]
            .get(&component.to_ascii_lowercase())
            .cloned())
    }
}

fn member_components(member: &str) -> Result<Vec<&str>, ArchiveError> {
    let components: Vec<&str> = member.split(['\\', '/']).collect();
    if components.iter().any(|component| {
        component.is_empty()
            || matches!(*component, "." | "..")
            || component.contains([':', '\0'])
    }) {
        return Err(ArchiveError::InvalidMember {
            member: member.to_owned(),
        });
    }
    Ok(components)
}

fn cache_key(member: &str) -> Result<String, ArchiveError> {
    Ok(member_components(member)?.join("/").to_ascii_lowercase())
}

#[cfg(test)]
mod tests;
