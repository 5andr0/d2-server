use std::{
    borrow::Cow,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    num::NonZeroU16,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use d2_items::item_codec::MODE_STORED;
use d2_save::{item_save::{ HeldCompactItem, ItemSaveTables, SavedCompactPlacement, SavedCompactRootEdit, StoredCompactItem, append_held_compact_item_to_draft, append_stored_compact_item, read_validated_player_items, relocate_saved_compact_root, }, save_header::{SaveHeader, checksum}, save_sections::{CountedCharacterSections, replace_parameterless_stat, write_waypoint_mask}};
use same_file::Handle;
use tempfile::NamedTempFile;

use crate::data_source::{DataKind, save_layout_path};
#[cfg(test)]
use super::hotkeys::read_image;
use super::{
    CharacterValidation, IntrinsicSkills, OWNER_LIFE_STAT,
    save_file::{self, GameSaveFacts, write_session_save},
    hotkeys::{HOTKEYS, HotkeyImage, Hotkeys},
    saved_stats::SavedStatSchema,
};

const SAVE_TIME: Range<usize> = 0x30..0x34;
const SAVE_TIME_EX: Range<usize> = 0x34..0x38;
const SAVE_CHECKSUM: Range<usize> = 0x0c..0x10;
// The first two v96 selected-skill rows hold the active hand choices.
const SAVE_LEFT_SELECTION: Range<usize> = 0x78..0x7c;
const SAVE_RIGHT_SELECTION: Range<usize> = 0x7c..0x80;
// The signed 32-bit save timestamp supports seconds through 2038-01-18 23:59:59 UTC.
const TIME32_MAX: u64 = 0x7fff_d27f;

#[derive(Clone, Copy)]
pub(super) struct InventorySnapshotAppend {
    pub(super) item: StoredCompactItem,
    pub(super) placement: SavedCompactPlacement,
}

impl InventorySnapshotAppend {
    fn stored(item: StoredCompactItem) -> Self {
        Self {
            item,
            placement: SavedCompactPlacement::Bag {
                x: item.x,
                y: item.y,
            },
        }
    }
}

pub(super) struct InventorySnapshotEdits<'a> {
    /// Final original-root placements, including a held root that an append would put second-to-last.
    pub(super) moves: &'a [SavedCompactRootEdit<'a>],
    pub(super) append: Option<InventorySnapshotAppend>,
    pub(super) stat: Option<(u32, u32)>,
}

enum SaveTarget<'a> {
    LocalSnapshot,
    LocalSnapshotWithIntrinsicSelections {
        selections: IntrinsicSkills,
    },
    LocalSnapshotWithStat {
        schema: &'a SavedStatSchema,
        id: u32,
        packed_value: u32,
    },
    LocalSnapshotWithInventory {
        schema: &'a SavedStatSchema,
        tables: &'a ItemSaveTables,
        edits: InventorySnapshotEdits<'a>,
        max_save_len: usize,
    },
    Realm,
}

pub(super) struct CharacterSnapshot {
    /// `None` keeps LAN and open host saves in memory.
    destination: Option<SnapshotDestination>,
    lock: Option<SnapshotLock>,
    published: bool,
    /// Only one-shot outputs need a new layout. Repeated writes keep the input's layout.
    snapshot_layout: Option<DataKind>,
    written: Option<Vec<u8>>,
    native: Option<NativeSaveWriter>,
}

/// Installed tables and game state needed to serialize the character.
#[derive(Clone)]
pub(crate) struct NativeSaveWriter {
    validation: Arc<CharacterValidation>,
    game: GameSaveFacts,
    /// Parameterless base stats changed since load replace the saved values.
    stats: Vec<(u32, i32)>,
    /// Live inventory and gold replace their loaded values.
    carried: Option<(Vec<u8>, i32)>,
    hands: Option<save_file::SavedHands>,
    /// The live unit's quest record of one difficulty, written in place of the loaded one.
    quest_record: Option<(u8, [u16; 48])>,
    npc_intro: Option<save_file::NpcIntroBanks>,
    /// The live unit's waypoint record of one difficulty, written in place of the loaded one.
    waypoints: Option<(u8, [u16; 8])>,
    pets: Option<save_file::SessionPets>,
    /// Replace the draft's hotkeys with the live player's 16 bindings.
    hotkeys: Option<super::hotkeys::HotkeyImage>,
    skills: Option<Vec<u8>>,
    /// Store the current act index (`0..5`) in the slot for this difficulty.
    act: Option<u8>,
    died: bool,
    progression: u8,
    /// The live corpse list: the saved dead body's position and item list, or `None` for a list
    /// without a body. `None` (outer) keeps the loaded corpse block.
    corpse: Option<Option<(u32, u32, Vec<u8>)>>,
}

impl NativeSaveWriter {
    pub(super) fn upgrade_realm_base(&self, bytes: &[u8]) -> Option<io::Result<Vec<u8>>> {
        self.validation.rewrite_old_save(bytes)
            .map(|result| result.map_err(super::old_save::Refusal::into_io))
    }

    pub(super) fn new(validation: Arc<CharacterValidation>, game: GameSaveFacts) -> Self {
        Self {
            validation,
            game,
            stats: Vec::new(),
            carried: None,
            hands: None,
            quest_record: None,
            npc_intro: None,
            waypoints: None,
            pets: None,
            hotkeys: None,
            skills: None,
            act: None,
            died: false,
            progression: 0,
            corpse: None,
        }
    }

    pub(super) fn with_corpse(mut self, corpse: Option<(u32, u32, Vec<u8>)>) -> Self {
        self.corpse = Some(corpse);
        self
    }

    pub(super) fn with_died(mut self) -> Self {
        self.died = true;
        self
    }

    pub(super) fn with_progression(mut self, progression: u8) -> Self {
        self.progression = progression;
        self
    }

    pub(super) fn with_hands(mut self, hands: save_file::SavedHands) -> Self {
        self.hands = Some(hands);
        self
    }

    pub(super) fn with_skills(mut self, skills: Vec<u8>) -> Self {
        self.skills = Some(skills);
        self
    }

    pub(super) fn with_act(mut self, act: u8) -> Self {
        self.act = Some(act);
        self
    }

    pub(super) fn with_hotkeys(mut self, hotkeys: super::hotkeys::HotkeyImage) -> Self {
        self.hotkeys = Some(hotkeys);
        self
    }

    pub(super) fn with_pets(mut self, pets: save_file::SessionPets) -> Self {
        self.pets = Some(pets);
        self
    }

    pub(super) fn with_quest_record(mut self, difficulty: u8, record: [u16; 48]) -> Self {
        self.quest_record = Some((difficulty, record));
        self
    }

    pub(super) fn with_npc_intro(mut self, intro: save_file::NpcIntroBanks) -> Self {
        self.npc_intro = Some(intro);
        self
    }

    pub(super) fn with_waypoints(mut self, difficulty: u8, words: [u16; 8]) -> Self {
        self.waypoints = Some((difficulty, words));
        self
    }

    pub(super) fn with_carried(mut self, list: Vec<u8>, gold: i32) -> Self {
        self.carried = Some((list, gold));
        self
    }

    pub(super) fn with_stat(mut self, id: u32, value: i32) -> Self {
        self.stats.push((id, value));
        self
    }

    /// Serialize the composed draft using the same writer as a loaded character.
    fn rewrite(&self, draft: &[u8], time32: i32) -> io::Result<Vec<u8>> {
        // The composed draft is an in-memory unit image; seal it for the v96 reader.
        let mut draft = draft.to_vec();
        if self.died {
            // Persist the death flag even if the draft predates the death.
            draft[0x24] |= 0x08;
        }
        draft[0x25] = advance_title(draft[0x25], self.progression);
        if let Some(hands) = self.hands {
            hands.write_to_draft(&mut draft);
        }
        if let Some(hotkeys) = &self.hotkeys {
            draft[super::hotkeys::HOTKEYS].copy_from_slice(hotkeys);
        }
        let length = u32::try_from(draft.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "save exceeds 4 GiB"))?;
        draft[8..12].copy_from_slice(&length.to_le_bytes());
        let sealed = checksum(&draft);
        draft[SAVE_CHECKSUM].copy_from_slice(&sealed.to_le_bytes());
        let tables = self.validation.save_file_tables()?;
        let carried = self
            .carried
            .as_ref()
            .map(|(list, gold)| (list.as_slice(), *gold));
        let quests = self.quest_record.as_ref().map(|(difficulty, record)| (*difficulty, record));
        let waypoints = self.waypoints.as_ref().map(|(difficulty, words)| (*difficulty, words));
        let corpse = self.corpse.as_ref().map(|corpse| corpse.as_ref().map(|(x, y, list)| (*x, *y, list.as_slice())));
        write_session_save(&draft, &tables, &self.game, time32, &self.stats, carried, quests, self.npc_intro, self.pets.as_ref(), waypoints, self.skills.as_deref(), self.act, corpse)
    }
}

/// Single-character hosts keep their lock across checkpoints. A paired winner
/// claims the same lock only while publishing, so a game without a winner leaves
/// no files and conflicting layouts cannot both pass the last freshness check.
struct SnapshotLock {
    path: PathBuf,
    handle: Handle,
    remove_on_drop: bool,
}

impl SnapshotLock {
    fn for_publication(output: &Path) -> io::Result<Self> {
        Self::acquire(output, None)
    }

    fn for_session(output: &Path, inputs: &[(&File, &'static str)]) -> io::Result<Self> {
        Self::acquire(output, Some(inputs))
    }

    fn acquire(output: &Path, session: Option<&[(&File, &'static str)]>) -> io::Result<Self> {
        let path = output.with_added_extension("lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let (file, created) = match options.clone().create_new(true).open(&path) {
            Ok(file) => (file, true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let _ = regular_file(&path)?;
                (options.open(&path)?, false)
            }
            Err(error) => return Err(error),
        };
        let handle = Handle::from_file(file)?;
        for &(input, message) in session.unwrap_or_default() {
            if handle == Handle::from_file(input.try_clone()?)? {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
            }
        }
        handle.as_file().try_lock().map_err(io::Error::from)?;
        require_owned(&path, &handle)?;
        Ok(Self { path, handle, remove_on_drop: created && session.is_none() })
    }

    fn check(&self) -> io::Result<()> {
        require_owned(&self.path, &self.handle)
    }
}

impl Drop for SnapshotLock {
    fn drop(&mut self) {
        if self.remove_on_drop && self.check().is_ok() {
            // Keep the handle locked until the temporary name is gone.
            let _ = fs::remove_file(&self.path);
        }
    }
}

struct SnapshotDestination {
    output: PathBuf,
    directory: PathBuf,
}

impl SnapshotDestination {
    fn require_fresh(&self) -> io::Result<()> {
        require_fresh(&self.output)?;
        require_fresh(&save_layout_path(&self.output))
    }

    /// An absent marker is part of an input save's layout. Publishing a snapshot
    /// at that path would turn an otherwise valid legacy save into an unreadable one.
    fn protect_input_layout(&self, input: &Path) -> io::Result<()> {
        let marker = Self::resolve(&save_layout_path(input))?;
        let aliases = marker.output == self.output;
        #[cfg(windows)]
        let aliases = aliases || (self.output.extension().is_some_and(|ext| {
            ext.as_encoded_bytes().eq_ignore_ascii_case(b"layout")
        }) && self.output.with_extension("").try_exists()?
            && same_file::is_same_file(self.output.with_extension(""), input)?);
        if aliases {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "character snapshot path must differ from each input's layout marker",
            ));
        }
        Ok(())
    }

    /// Readers treat an absent marker as legacy, so the complete marker must be visible
    /// before the save. An interrupted attempt can leave an orphan marker, which blocks
    /// reuse of this destination just like an existing save.
    fn publish(
        &self,
        kind: DataKind,
        publish_save: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        self.require_fresh()?;
        if kind == DataKind::Legacy {
            return publish_save(&self.output);
        }

        let marker = save_layout_path(&self.output);
        let mut staging = NamedTempFile::new_in(&self.directory)?;
        staging.write_all(b"d2r\n")?;
        staging.as_file().sync_all()?;
        let owned = Handle::from_file(staging.as_file().try_clone()?)?;
        require_fresh(&self.output)?;
        staging
            .persist_noclobber(&marker)
            .map_err(|error| error.error)?;
        let finish = || {
            // Make the marker's directory entry durable before adding the save entry.
            #[cfg(unix)]
            File::open(&self.directory)?.sync_all()?;
            require_owned(&marker, &owned)?;
            publish_save(&self.output)
        };
        if let Err(error) = finish() {
            // A competing save belongs to its writer. Roll back only our own marker.
            require_owned(&marker, &owned)?;
            fs::remove_file(&marker)?;
            return Err(error);
        }
        Ok(())
    }

    fn resolve(output: &Path) -> io::Result<Self> {
        let file_name = output.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a character snapshot file name",
            )
        })?;
        #[cfg(windows)]
        {
            // A Win32 stream or a name normalized by Win32 need not denote a distinct file.
            let name = file_name.to_string_lossy();
            if name.contains(':') || name.ends_with([' ', '.']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "character snapshot requires an ordinary file name",
                ));
            }
        }
        let directory = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let directory = fs::canonicalize(directory)?;
        let output = directory.join(file_name);
        Ok(Self { output, directory })
    }

    fn resolve_in_place(source: &Path) -> io::Result<Self> {
        let destination = Self::resolve(source)?;
        if fs::canonicalize(source)? != destination.output {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "in-place character save requires an ordinary file path",
            ));
        }
        Ok(destination)
    }

    fn resolve_paired(output: &Path) -> io::Result<Self> {
        let last = output
            .as_os_str()
            .as_encoded_bytes()
            .rsplit(|&byte| std::path::is_separator(char::from(byte)))
            .next();
        if matches!(last, Some(b"" | b"." | b"..") | None) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a character snapshot file name",
            ));
        }
        let destination = Self::resolve(output)?;
        #[cfg(windows)]
        if is_windows_device_name(
            destination
                .output
                .file_name()
                .expect("resolved snapshot name"),
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "character snapshot requires an ordinary file name",
            ));
        }
        if !fs::metadata(&destination.directory)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "character snapshot parent must be a directory",
            ));
        }
        Ok(destination)
    }
}

#[cfg(windows)]
fn is_windows_device_name(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|port| {
            matches!(
                port,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

impl CharacterSnapshot {
    #[cfg(test)]
    pub(super) fn open(source: &Path, source_file: &File, output: &Path) -> io::Result<Self> {
        Self::open_with_template(source, source_file, output, None, DataKind::Legacy)
    }

    pub(super) fn open_paired(output: &Path, kind: DataKind, inputs: [&Path; 2]) -> io::Result<Self> {
        let destination = SnapshotDestination::resolve_paired(output)?;
        for input in inputs {
            destination.protect_input_layout(input)?;
        }
        // The filesystem resolves existing aliases to either input. The output
        // stays vacant until the winning owner publishes it through no-clobber.
        destination.require_fresh()?;
        Ok(Self {
            destination: Some(destination),
            lock: None,
            published: false,
            snapshot_layout: Some(kind),
            written: None,
            native: None,
        })
    }

    pub(super) fn open_with_template(
        source: &Path,
        source_file: &File,
        output: &Path,
        template: Option<(&Path, &File)>,
        kind: DataKind,
    ) -> io::Result<Self> {
        let destination = SnapshotDestination::resolve(output)?;
        destination.protect_input_layout(source)?;
        if let Some((path, _)) = template {
            destination.protect_input_layout(path)?;
        }
        let output = &destination.output;
        if *output == fs::canonicalize(source)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "character snapshot path must differ from the source save",
            ));
        }
        destination.require_fresh()?;

        let source_lock = (source_file, "character snapshot lock aliases the source save");
        let lock = if let Some((_, template_file)) = template {
            let template_lock = (template_file, "character snapshot lock aliases the fresh character template");
            SnapshotLock::for_session(output, &[source_lock, template_lock])?
        } else {
            SnapshotLock::for_session(output, &[source_lock])?
        };
        destination.require_fresh()?;

        Ok(Self {
            destination: Some(destination),
            lock: Some(lock),
            published: false,
            snapshot_layout: Some(kind),
            written: None,
            native: None,
        })
    }

    /// Rewrite the configured save itself at every save trigger, holding a
    /// sibling `.lock` for the host's lifetime.
    pub(super) fn open_in_place(source: &Path, source_file: &File) -> io::Result<Self> {
        Self::lock_in_place(
            SnapshotDestination::resolve_in_place(source)?,
            &[(source_file, "character save lock aliases the save")],
        )
    }

    pub(super) fn open_in_place_pair(paths: [&Path; 2]) -> io::Result<[Self; 2]> {
        let first = SnapshotDestination::resolve_in_place(paths[0])?;
        let second = SnapshotDestination::resolve_in_place(paths[1])?;
        let saves = [
            Handle::from_path(&first.output)?,
            Handle::from_path(&second.output)?,
        ];
        let message = "character save lock aliases a paired save";
        // Check both directions before creating either persistent lock. A hard link
        // can give the other save an unrelated name even in a different directory.
        for destination in [&first, &second] {
            if let Some(lock) = regular_file(&destination.output.with_added_extension("lock"))?
                && saves.contains(&lock)
            {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
            }
        }
        let inputs = [(saves[0].as_file(), message), (saves[1].as_file(), message)];
        Ok([
            Self::lock_in_place(first, &inputs)?,
            Self::lock_in_place(second, &inputs)?,
        ])
    }

    fn lock_in_place(
        destination: SnapshotDestination,
        inputs: &[(&File, &'static str)],
    ) -> io::Result<Self> {
        let lock = SnapshotLock::for_session(&destination.output, inputs)?;
        Ok(Self {
            destination: Some(destination),
            lock: Some(lock),
            published: false,
            snapshot_layout: None,
            written: None,
            native: None,
        })
    }

    /// Rebuild the full save in memory on every LAN or open host trigger, even when unchanged.
    pub(super) fn in_memory() -> Self {
        Self {
            destination: None,
            lock: None,
            published: false,
            snapshot_layout: None,
            written: None,
            native: None,
        }
    }

    /// Use the character save writer for all subsequent triggers.
    pub(super) fn set_native_writer(&mut self, writer: NativeSaveWriter) {
        self.native = Some(writer);
    }

    pub(super) fn is_in_place(&self) -> bool {
        self.snapshot_layout.is_none()
    }

    /// The bytes most recently written in place, for the next admission.
    pub(super) fn take_written(&mut self) -> Option<Vec<u8>> {
        self.written.take()
    }

    pub(super) fn write(&mut self, baseline: &[u8], hotkeys: &Hotkeys) -> io::Result<()> {
        self.write_at(baseline, hotkeys, SystemTime::now())
    }

    /// Publish intrinsic hand choices already accepted by the owning local profile.
    pub(super) fn write_with_intrinsic_selections(
        &mut self,
        baseline: &[u8],
        bindings: &Hotkeys,
        selections: IntrinsicSkills,
    ) -> io::Result<()> {
        self.write_snapshot_at(
            baseline,
            bindings,
            SystemTime::now(),
            SaveTarget::LocalSnapshotWithIntrinsicSelections { selections },
        )
    }

    /// Publish an explicit edit using a raw value already encoded by its authoritative owner.
    pub(super) fn write_with_stat(
        &mut self,
        baseline: &[u8],
        hotkeys: &Hotkeys,
        schema: &SavedStatSchema,
        id: u32,
        packed_value: u32,
    ) -> io::Result<()> {
        self.write_snapshot_at(
            baseline,
            hotkeys,
            SystemTime::now(),
            SaveTarget::LocalSnapshotWithStat {
                schema,
                id,
                packed_value,
            },
        )
    }

    /// Publish an item whose placement was authorized by the caller.
    #[cfg(test)]
    pub(super) fn write_with_item(
        &mut self,
        baseline: &[u8],
        hotkeys: &Hotkeys,
        schema: &SavedStatSchema,
        tables: &ItemSaveTables,
        item: StoredCompactItem,
        max_save_len: usize,
    ) -> io::Result<()> {
        self.write_with_item_and_stat(
            baseline,
            hotkeys,
            schema,
            tables,
            (item, None),
            max_save_len,
        )
    }

    /// Publish an authorized item with an optional (stat ID, packed value) edit.
    #[cfg(test)]
    pub(super) fn write_with_item_and_stat(
        &mut self,
        baseline: &[u8],
        hotkeys: &Hotkeys,
        schema: &SavedStatSchema,
        tables: &ItemSaveTables,
        item_and_stat: (StoredCompactItem, Option<(u32, u32)>),
        max_save_len: usize,
    ) -> io::Result<()> {
        let (item, stat) = item_and_stat;
        self.write_with_inventory(
            baseline,
            hotkeys,
            schema,
            tables,
            InventorySnapshotEdits {
                moves: &[],
                append: Some(InventorySnapshotAppend::stored(item)),
                stat,
            },
            max_save_len,
        )
    }

    pub(super) fn accepts_changes(&self) -> bool {
        self.is_in_place() || !self.published
    }

    /// Publish this owner's final prepared inventory and any earned packed stat once.
    pub(super) fn write_with_inventory(
        &mut self,
        baseline: &[u8],
        hotkeys: &Hotkeys,
        schema: &SavedStatSchema,
        tables: &ItemSaveTables,
        edits: InventorySnapshotEdits<'_>,
        max_save_len: usize,
    ) -> io::Result<()> {
        self.write_snapshot_at(
            baseline,
            hotkeys,
            SystemTime::now(),
            SaveTarget::LocalSnapshotWithInventory {
                schema,
                tables,
                edits,
                max_save_len,
            },
        )
    }

    fn write_at(&mut self, baseline: &[u8], hotkeys: &Hotkeys, now: SystemTime) -> io::Result<()> {
        self.write_snapshot_at(baseline, hotkeys, now, SaveTarget::LocalSnapshot)
    }

    fn write_snapshot_at(
        &mut self,
        baseline: &[u8],
        hotkeys: &Hotkeys,
        now: SystemTime,
        target: SaveTarget<'_>,
    ) -> io::Result<()> {
        if !self.accepts_changes() {
            return Ok(());
        }
        let bytes = save_at(baseline, &hotkeys.image(), now, target, self.native.as_ref())?;
        let Some(destination) = &self.destination else {
            // Replace only the client's in-memory save buffer.
            self.written = Some(bytes);
            self.published = true;
            return Ok(());
        };
        let started = std::time::Instant::now();
        let mut staging = NamedTempFile::new_in(&destination.directory)?;
        staging.write_all(&bytes)?;
        staging.as_file().sync_all()?;
        // The durable flush waits on the volume; other processes' writes can make it slow.
        let flushed = started.elapsed();
        if flushed >= std::time::Duration::from_secs(1) {
            eprintln!("character save flush took {} ms", flushed.as_millis());
        }

        let publication;
        let lock = match &self.lock {
            Some(lock) => lock,
            None => {
                publication = SnapshotLock::for_publication(&destination.output)?;
                &publication
            }
        };
        lock.check()?;
        if let Some(kind) = self.snapshot_layout {
            destination.publish(kind, |output| {
                if kind == DataKind::D2r {
                    // Flushing the marker can block after the first ownership check.
                    lock.check()?;
                }
                staging
                    .persist_noclobber(output)
                    .map_err(|error| error.error)?;
                Ok(())
            })?;
        } else {
            // Replace atomically so an interrupted write leaves the previous save.
            staging
                .persist(&destination.output)
                .map_err(|error| error.error)?;
            self.written = Some(bytes);
        }
        self.published = true;
        Ok(())
    }
}

fn require_fresh(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("character snapshot output already exists: {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn regular_file(path: &Path) -> io::Result<Option<Handle>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Handle::from_path(path).map(Some),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "character snapshot and lock paths must be regular files",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn require_owned(path: &Path, expected: &Handle) -> io::Result<()> {
    if regular_file(path)?.as_ref() == Some(expected) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "character snapshot file ownership changed",
    ))
}

/// Serialize a realm candidate and apply the normalized unchanged-save gate.
#[cfg(test)]
pub(super) fn save_hotkey_image_at(
    baseline: &[u8],
    hotkeys: &HotkeyImage,
    now: SystemTime,
) -> io::Result<Option<Vec<u8>>> {
    read_image(baseline)?;
    let candidate = realm_candidate_at(baseline, hotkeys, now, None)?;
    let cached = super::save_gate::normalized_crc(baseline);
    Ok(
        match super::save_gate::decide(cached, baseline, &candidate) {
            super::save_gate::GateDecision::Unchanged => None,
            super::save_gate::GateDecision::Deliver { .. } => Some(candidate),
        },
    )
}

/// Prepare a realm save with retained bytes, current hotkeys and timestamp, extended time -1 and a
/// fresh checksum.
pub(super) fn realm_candidate_at(
    baseline: &[u8],
    hotkeys: &HotkeyImage,
    now: SystemTime,
    native: Option<&NativeSaveWriter>,
) -> io::Result<Vec<u8>> {
    save_at(baseline, hotkeys, now, SaveTarget::Realm, native)
}

/// Compose checked prepared-world fields into the base for terminal save edits.
pub(super) fn prepared_snapshot_base<'a>(
    baseline: &'a [u8],
    difficulty: u8,
    changed_mask: Option<u64>,
    life_q8: Option<NonZeroU16>,
    idle_experience: Option<u32>,
    allocation: Option<super::StrengthAllocation>,
    schema: &SavedStatSchema,
) -> io::Result<Cow<'a, [u8]>> {
    if changed_mask.is_none()
        && life_q8.is_none()
        && idle_experience.is_none()
        && allocation.is_none()
    {
        return Ok(Cow::Borrowed(baseline));
    }
    SaveHeader::parse(baseline)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut draft = baseline.to_vec();
    if let Some(mask) = changed_mask {
        write_waypoint_mask(&mut draft, usize::from(difficulty), mask).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "short saved waypoint mask")
        })?;
    }
    if let Some(life) = life_q8 {
        replace_parameterless_stat(
            &mut draft,
            u32::from(OWNER_LIFE_STAT),
            u32::from(life.get()),
            |id| schema.widths(id),
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    }
    if let Some(total) = idle_experience {
        replace_parameterless_stat(&mut draft, super::EXPERIENCE_STAT, total, |id| {
            schema.widths(id)
        })
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    }
    if let Some(allocation) = allocation {
        allocation.write(&mut draft, schema)?;
    }
    let sealed = checksum(&draft);
    draft[SAVE_CHECKSUM].copy_from_slice(&sealed.to_le_bytes());
    Ok(Cow::Owned(draft))
}

/// Prepare the same inventory edits for command acceptance and terminal publication.
pub(super) fn prepare_inventory_draft(
    baseline: &[u8],
    hotkeys: &HotkeyImage,
    schema: &SavedStatSchema,
    tables: &ItemSaveTables,
    moves: &[SavedCompactRootEdit<'_>],
    append: Option<InventorySnapshotAppend>,
    max_save_len: usize,
) -> io::Result<Vec<u8>> {
    let invalid_data = |error| io::Error::new(io::ErrorKind::InvalidData, error);
    let (append, held_append) = match append {
        Some(InventorySnapshotAppend {
            item,
            placement: SavedCompactPlacement::Cursor { x, y },
        }) => (
            None,
            Some(HeldCompactItem {
                code: item.code,
                format: item.format,
                x,
                y,
            }),
        ),
        append => (append, None),
    };
    let mut bytes = if let Some(append) = append {
        append_stored_compact_item(
            baseline,
            append.item,
            |id| schema.widths(id),
            tables,
            max_save_len,
        )
        .map_err(invalid_data)?
    } else {
        SaveHeader::parse(baseline)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if baseline.len() > max_save_len {
            return Err(invalid_data(format!(
                "source save exceeds {max_save_len} bytes"
            )));
        }
        baseline.to_vec()
    };

    // The attachment guard must see bindings already accepted from this owner.
    bytes[HOTKEYS].copy_from_slice(hotkeys);
    let relocate = |draft: &mut [u8], edit: &SavedCompactRootEdit<'_>| {
        relocate_saved_compact_root(
            draft,
            SavedCompactRootEdit {
                record_index: edit.record_index,
                source_range: edit.source_range.clone(),
                source_record: edit.source_record,
                placement: edit.placement,
            },
            |id| schema.widths(id),
            tables,
        )
        .map_err(invalid_data)
    };
    let duplicate_cursor =
        || io::Error::new(io::ErrorKind::InvalidInput, "multiple saved cursor edits");
    let mut held = None;
    for edit in moves {
        match edit.placement {
            SavedCompactPlacement::Bag { .. } => {
                relocate(&mut bytes, edit)?;
            }
            SavedCompactPlacement::Cursor { .. } => {
                if held_append.is_some() || held.replace(edit).is_some() {
                    return Err(duplicate_cursor());
                }
            }
        }
    }
    // Bag edits keep every record span stable. Move the only final cursor root last.
    if let Some(append) = append
        .filter(|append| append.placement != InventorySnapshotAppend::stored(append.item).placement)
    {
        let (record_index, source_range) =
            locate_appended_root(baseline, &bytes, schema, tables, append.item)?;
        let source_record = bytes[source_range.clone()].to_vec();
        relocate(
            &mut bytes,
            &SavedCompactRootEdit {
                record_index,
                source_range,
                source_record: &source_record,
                placement: append.placement,
            },
        )?;
    }
    if let Some(edit) = held {
        relocate(&mut bytes, edit)?;
    }
    if let Some(item) = held_append {
        // A new held root never enters the carried sequence used by saved item indices.
        append_held_compact_item_to_draft(
            &mut bytes,
            item,
            |id| schema.widths(id),
            tables,
            max_save_len,
        )
        .map_err(invalid_data)?;
    }
    Ok(bytes)
}

fn locate_appended_root(
    baseline: &[u8],
    draft: &[u8],
    schema: &SavedStatSchema,
    tables: &ItemSaveTables,
    appended: StoredCompactItem,
) -> io::Result<(usize, Range<usize>)> {
    let sections = CountedCharacterSections::parse(draft, |id| schema.widths(id))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let saved = read_validated_player_items(draft, sections.items_offset, tables)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    // The append moves the corpse and following bytes by exactly the added extent.
    let inserted_range = draft
        .len()
        .checked_sub(baseline.len())
        .filter(|&len| len != 0)
        .and_then(|len| saved.inventory.end.checked_sub(len))
        .map(|start| start..saved.inventory.end);
    if let Some(range) = inserted_range
        && let Some(record) = saved.records.last()
        && record.parent.is_none()
        && record.bytes == range
        && baseline.get(range.start..) == Some(&draft[range.end..])
        && record.item.code == appended.code
        && record.item.format == u32::from(appended.format)
        && (record.item.mode, record.item.page) == (MODE_STORED, 1)
        && record.item.x == u32::from(appended.x)
        && record.item.y == u32::from(appended.y)
    {
        return Ok((saved.records.len() - 1, range));
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "saved append does not identify an inserted player root",
    ))
}

fn save_at(
    baseline: &[u8],
    hotkeys: &HotkeyImage,
    now: SystemTime,
    target: SaveTarget<'_>,
    native: Option<&NativeSaveWriter>,
) -> io::Result<Vec<u8>> {
    if !matches!(target, SaveTarget::LocalSnapshotWithInventory { .. }) {
        SaveHeader::parse(baseline)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    }
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
        .as_secs();
    let time = if seconds <= TIME32_MAX {
        seconds as i32
    } else {
        -1
    };
    let mut bytes = match &target {
        SaveTarget::LocalSnapshotWithInventory {
            schema,
            tables,
            edits,
            max_save_len,
        } => prepare_inventory_draft(
            baseline,
            hotkeys,
            schema,
            tables,
            edits.moves,
            edits.append,
            *max_save_len,
        )?,
        _ => {
            let mut bytes = baseline.to_vec();
            bytes[HOTKEYS].copy_from_slice(hotkeys);
            bytes
        }
    };
    if let SaveTarget::LocalSnapshotWithStat {
        schema,
        id,
        packed_value,
    }
    | SaveTarget::LocalSnapshotWithInventory {
        schema,
        edits:
            InventorySnapshotEdits {
                stat: Some((id, packed_value)),
                ..
            },
        ..
    } = target
    {
        replace_parameterless_stat(&mut bytes, id, packed_value, |id| schema.widths(id))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    }
    if let SaveTarget::LocalSnapshotWithIntrinsicSelections { selections } = target {
        for (selected, row) in [
            (selections.left, SAVE_LEFT_SELECTION),
            (selections.right, SAVE_RIGHT_SELECTION),
        ] {
            let Some(skill) = selected else {
                continue;
            };
            if skill > 0x0fff {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "intrinsic skill ID exceeds 12 bits",
                ));
            }
            let [lo, hi] = skill.to_le_bytes();
            bytes[row].copy_from_slice(&[lo, hi, 0, 0]);
        }
    }
    if let Some(native) = native {
        // Both local and realm saves set the extended time to -1.
        return native.rewrite(&bytes, time);
    }
    bytes[SAVE_TIME].copy_from_slice(&time.to_le_bytes());
    if matches!(target, SaveTarget::Realm) {
        // The realm serializer sets the extended time to -1.
        bytes[SAVE_TIME_EX].fill(0xff);
    }
    let checksum = checksum(&bytes);
    bytes[SAVE_CHECKSUM].copy_from_slice(&checksum.to_le_bytes());
    Ok(bytes)
}

/// The low five bits of the second status byte hold cumulative act progress.
pub(super) fn advance_title(saved: u8, earned: u8) -> u8 {
    (saved & !0x1f) | (saved & 0x1f).max(earned & 0x1f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_save::save_header::{HEADER_LEN, MAGIC, VERSION};
    use std::time::Duration;

    #[test]
    fn quest_progress_only_advances_the_five_title_bits() {
        assert_eq!(advance_title(0xe3, 5), 0xe5);
        assert_eq!(advance_title(0x8a, 4), 0x8a);
        assert_eq!(advance_title(0x4f, 0), 0x4f);
    }

    #[test]
    fn in_place_save_rewrites_the_source_at_every_trigger_under_one_lock() {
        // Rewrite the character file on each trigger, even if its contents are unchanged.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Persisted.d2s");
        let original = baseline();
        fs::write(&path, &original).unwrap();
        let source = File::open(&path).unwrap();
        let mut persisted = CharacterSnapshot::open_in_place(&path, &source).unwrap();
        assert!(persisted.is_in_place() && persisted.accepts_changes());
        assert!(
            CharacterSnapshot::open_in_place(&path, &source).is_err(),
            "a second writer acquired the save lock"
        );
        drop(source);

        let mut hotkeys = Hotkeys::read(&original).unwrap();
        let first_at = UNIX_EPOCH + Duration::from_secs(100);
        persisted.write_at(&original, &hotkeys, first_at).unwrap();
        let first = fs::read(&path).unwrap();
        assert_eq!(persisted.take_written().as_deref(), Some(first.as_slice()));
        let mut expected = original.clone();
        expected[SAVE_TIME].copy_from_slice(&100_i32.to_le_bytes());
        let sum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(
            first, expected,
            "an unchanged trigger still rewrites the time"
        );
        assert!(persisted.accepts_changes());

        let bind = d2_gs::d2gs_messages::c2s::BindHotkey {
            skill: 54,
            left: false,
            hotkey: 2,
            item_id: u32::MAX,
        };
        assert!(hotkeys.bind(&bind, 400, |_| true));
        let second_at = UNIX_EPOCH + Duration::from_secs(200);
        persisted.write_at(&original, &hotkeys, second_at).unwrap();
        let second = fs::read(&path).unwrap();
        assert_eq!(&second[0x40..0x44], &[54, 0, 0, 0]);
        assert_eq!(&second[SAVE_TIME], &200_i32.to_le_bytes());
        assert_eq!(&second[SAVE_TIME_EX], &original[SAVE_TIME_EX]);
        assert!(SaveHeader::parse(&second).is_ok());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
        drop(persisted);
        let reopened = File::open(&path).unwrap();
        assert!(CharacterSnapshot::open_in_place(&path, &reopened).is_ok());
    }

    #[test]
    fn paired_snapshot_winner_path_preserves_existing_input_aliases() {
        let directory = tempfile::tempdir().unwrap();
        let primary = directory.path().join("primary.d2s");
        let peer = directory.path().join("peer.d2s");
        let alias = directory.path().join("existing alias.d2s");
        let output = directory.path().join("Winner \u{00c9}lan.d2s");
        let raced_output = directory.path().join("Late winner.d2s");
        let contents = baseline();
        fs::write(&primary, &contents).unwrap();
        fs::write(&peer, b"peer input").unwrap();
        fs::hard_link(&peer, &alias).unwrap();
        for path in [&primary, &peer, &alias] {
            assert!(matches!(
                CharacterSnapshot::open_paired(path, DataKind::Legacy, [&primary, &peer]),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists
            ));
        }

        let mut snapshot = CharacterSnapshot::open_paired(&output, DataKind::Legacy, [&primary, &peer]).unwrap();
        let mut raced = CharacterSnapshot::open_paired(&raced_output, DataKind::Legacy, [&primary, &peer]).unwrap();
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 3);
        let bindings = Hotkeys::read(&contents).unwrap();
        let saved_at = UNIX_EPOCH + Duration::from_secs(100);
        snapshot.write_at(&contents, &bindings, saved_at).unwrap();
        let winner = fs::read(&output).unwrap();
        assert_eq!(
            SaveHeader::parse(&winner).unwrap().name,
            SaveHeader::parse(&contents).unwrap().name
        );

        fs::hard_link(&primary, &raced_output).unwrap();
        assert!(raced.write_at(&contents, &bindings, saved_at).is_err());
        assert_eq!(fs::read(&raced_output).unwrap(), contents);
        assert_eq!(fs::read(&primary).unwrap(), contents);
        assert_eq!(fs::read(&peer).unwrap(), b"peer input");
        assert_eq!(fs::read(&alias).unwrap(), b"peer input");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 5);
    }

    fn baseline() -> Vec<u8> {
        let mut bytes = vec![0xa5; HEADER_LEN + 19];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        let length = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&length.to_le_bytes());
        let checksum = checksum(&bytes);
        bytes[SAVE_CHECKSUM].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }

    fn for_each_snapshot(
        check: impl Fn(DataKind, &Path, &dyn Fn() -> io::Result<CharacterSnapshot>),
    ) {
        for kind in [DataKind::Legacy, DataKind::D2r] {
            for paired in [false, true] {
                let directory = tempfile::tempdir().unwrap();
                let source = directory.path().join("input.d2s");
                let output = directory.path().join("snapshot.d2s");
                fs::write(&source, baseline()).unwrap();
                let file = File::open(&source).unwrap();
                check(kind, &output, &|| {
                    if paired {
                        CharacterSnapshot::open_paired(&output, kind, [&source, &source])
                    } else {
                        CharacterSnapshot::open_with_template(&source, &file, &output, None, kind)
                    }
                });
                assert_eq!(fs::read(&source).unwrap(), baseline());
            }
        }
    }

    #[test]
    fn snapshot_layout_keeps_absent_input_and_template_markers_vacant() {
        let directory = tempfile::tempdir().unwrap();
        let primary = directory.path().join("Hero.d2s");
        let other = directory.path().join("Other hero.d2s");
        let nested = directory.path().join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(&primary, b"primary").unwrap();
        fs::write(&other, b"peer or template").unwrap();
        let file = File::open(&primary).unwrap();
        let template = File::open(&other).unwrap();

        for input in [&primary, &other] {
            let marker = save_layout_path(input);
            let output = nested.join("..").join(marker.file_name().unwrap());
            let single = CharacterSnapshot::open_with_template(
                &primary, &file, &output, Some((&other, &template)), DataKind::Legacy,
            );
            let paired = CharacterSnapshot::open_paired(
                &output, DataKind::Legacy, [&primary, &other],
            );
            for attempt in [single, paired] {
                assert!(matches!(attempt, Err(e) if e.kind() == io::ErrorKind::InvalidInput));
            }
            assert!(!marker.exists());
            assert!(!output.with_added_extension("lock").exists());
            crate::data_source::check_save_layout(input, DataKind::Legacy).unwrap();
        }
        let unrelated = nested.join("Hero.d2s.layout");
        assert!(CharacterSnapshot::open(&primary, &file, &unrelated).is_ok());
        assert_eq!(fs::read(primary).unwrap(), b"primary");
        assert_eq!(fs::read(other).unwrap(), b"peer or template");
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_layout_follows_directory_aliases_but_keeps_the_input_name() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("original.d2s");
        fs::write(&save, baseline()).unwrap();
        let alias = dir.path().join("selected.d2s");
        symlink(&save, &alias).unwrap();
        symlink(dir.path(), dir.path().join("redirect")).unwrap();
        let file = File::open(&alias).unwrap();
        let output = dir.path().join("redirect/selected.d2s.layout");
        assert!(matches!(
            CharacterSnapshot::open(&alias, &file, &output),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput
        ));
        assert!(!save_layout_path(&alias).exists());
        assert!(!output.with_added_extension("lock").exists());
    }

    #[test]
    fn snapshot_layout_rejects_occupied_saves_and_stale_markers() {
        for_each_snapshot(|_, output, open| {
            let marker = save_layout_path(output);
            fs::write(output, b"classic").unwrap();
            assert!(matches!(open(), Err(e) if e.kind() == io::ErrorKind::AlreadyExists));
            assert_eq!(fs::read(output).unwrap(), b"classic");
            assert!(!marker.exists());
            fs::remove_file(output).unwrap();
            for stale in ["d2r\n", "legacy\n", "unrecognized"] {
                fs::write(&marker, stale).unwrap();
                assert!(matches!(open(), Err(e) if e.kind() == io::ErrorKind::AlreadyExists));
                assert_eq!(fs::read(&marker).unwrap(), stale.as_bytes());
                assert!(!output.exists());
                assert!(!output.with_added_extension("lock").exists());
            }
        });
    }

    #[test]
    fn snapshot_layout_rechecks_a_vacant_path_after_reading_the_published_save() {
        use crate::data_source::{check_save_layout, read_save_with_layout};

        for_each_snapshot(|kind, output, open| {
            let contents = baseline();
            let hotkeys = Hotkeys::read(&contents).unwrap();
            let mut snapshot = open().unwrap();
            check_save_layout(output, DataKind::Legacy).unwrap();
            let result = read_save_with_layout(output, DataKind::Legacy, || {
                // Finish publication between the reader's preflight and its file open.
                snapshot.write_at(&contents, &hotkeys, UNIX_EPOCH).unwrap();
                fs::read(output)
            });
            let saved = fs::read(output).unwrap();
            if kind == DataKind::Legacy {
                assert_eq!(result.unwrap(), saved);
                assert!(!save_layout_path(output).exists());
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                assert!(error.to_string().contains("written under the d2r data layout"));
                assert_eq!(read_save_with_layout(output, kind, || fs::read(output)).unwrap(), saved);
            }
        });
    }

    #[test]
    fn snapshot_layout_publishes_once_after_retry_and_reloads_under_its_own_layout() {
        for_each_snapshot(|kind, output, open| {
            let contents = baseline();
            let hotkeys = Hotkeys::read(&contents).unwrap();
            let marker = save_layout_path(output);
            let mut snapshot = open().unwrap();
            let entries = || fs::read_dir(output.parent().unwrap()).unwrap().count();
            let initial = entries();
            assert!(!marker.exists() && !output.exists());
            assert!(snapshot.write_at(&[], &hotkeys, UNIX_EPOCH).is_err());
            assert_eq!(entries(), initial);

            for occupied in [output, marker.as_path()] {
                fs::write(occupied, b"late arrival").unwrap();
                let error = snapshot.write_at(&contents, &hotkeys, UNIX_EPOCH).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
                assert_eq!(fs::read(occupied).unwrap(), b"late arrival");
                assert_eq!(entries(), initial + 1);
                fs::remove_file(occupied).unwrap();
            }

            snapshot.write_at(&contents, &hotkeys, UNIX_EPOCH).unwrap();
            let saved = fs::read(output).unwrap();
            SaveHeader::parse(&saved).unwrap();
            assert_eq!(&saved[4..8], &96_u32.to_le_bytes());
            crate::data_source::check_save_layout(output, kind).unwrap();
            if kind == DataKind::D2r {
                assert_eq!(fs::read(&marker).unwrap(), b"d2r\n");
            } else {
                assert!(!marker.exists());
            }
            assert_eq!(entries(), initial + 1 + usize::from(kind == DataKind::D2r));
            fs::write(&marker, b"replacement").unwrap();
            snapshot
                .write_at(&contents, &hotkeys, UNIX_EPOCH + Duration::from_secs(1))
                .unwrap();
            assert_eq!(fs::read(output).unwrap(), saved);
            assert_eq!(fs::read(&marker).unwrap(), b"replacement");
        });
    }

    #[test]
    fn snapshot_layout_serializes_paired_and_single_publication() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("input.d2s");
        let output = directory.path().join("winner.d2s");
        let marker = save_layout_path(&output);
        let lock_path = output.with_added_extension("lock");
        let contents = baseline();
        let keys = Hotkeys::read(&contents).unwrap();
        fs::write(&source, &contents).unwrap();
        let file = File::open(&source).unwrap();

        // Both games can prepare before either owner has won the item.
        let mut legacy = CharacterSnapshot::open_paired(&output, DataKind::Legacy, [&source, &source]).unwrap();
        let mut converted = CharacterSnapshot::open_paired(&output, DataKind::D2r, [&source, &source]).unwrap();
        assert!(!lock_path.exists());
        let held = SnapshotLock::for_publication(&output).unwrap();
        assert!(legacy.write_at(&contents, &keys, UNIX_EPOCH).is_err());
        assert!(converted.write_at(&contents, &keys, UNIX_EPOCH).is_err());
        assert!(CharacterSnapshot::open(&source, &file, &output).is_err());
        assert!(!output.exists() && !marker.exists());
        drop(held);
        assert!(!lock_path.exists());

        // Releasing a session lock permits a retry without adopting its lock file.
        let single = CharacterSnapshot::open(&source, &file, &output).unwrap();
        let persistent = Handle::from_path(&lock_path).unwrap();
        assert!(converted.write_at(&contents, &keys, UNIX_EPOCH).is_err());
        assert!(!output.exists() && !marker.exists());
        drop(single);

        converted.write_at(&contents, &keys, UNIX_EPOCH).unwrap();
        let saved = fs::read(&output).unwrap();
        assert!(legacy.write_at(&contents, &keys, UNIX_EPOCH).is_err());
        assert_eq!(fs::read(&output).unwrap(), saved);
        crate::data_source::check_save_layout(&output, DataKind::D2r).unwrap();
        require_owned(&lock_path, &persistent).unwrap();
        assert_eq!(fs::read(source).unwrap(), contents);
    }

    #[test]
    fn snapshot_layout_temporary_lock_never_removes_a_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("winner.d2s");
        let path = output.with_added_extension("lock");
        let held = SnapshotLock::for_publication(&output).unwrap();
        fs::rename(&path, directory.path().join("old.lock")).unwrap();
        fs::write(&path, b"new owner").unwrap();
        assert!(held.check().is_err());
        drop(held);
        assert_eq!(fs::read(&path).unwrap(), b"new owner");
    }

    #[test]
    fn snapshot_layout_precedes_the_save_and_rolls_back_only_its_own_marker() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("snapshot.d2s");
        let destination = SnapshotDestination::resolve(&output).unwrap();
        let marker = save_layout_path(&output);
        for kind in [DataKind::Legacy, DataKind::D2r] {
            let result = destination.publish(kind, |path| {
                crate::data_source::check_save_layout(path, kind)?;
                assert!(!path.exists());
                fs::write(path, b"competing save")?;
                File::create_new(path).map(|_| ())
            });
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&output).unwrap(), b"competing save");
            assert!(!marker.exists());
            fs::remove_file(&output).unwrap();
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
        }

        let result = destination.publish(DataKind::D2r, |_| {
            fs::rename(&marker, directory.path().join("moved"))?;
            fs::write(&marker, b"replacement")?;
            Err(io::Error::other("save failed"))
        });
        assert!(result.is_err());
        assert!(!output.exists());
        assert_eq!(fs::read(&marker).unwrap(), b"replacement");
    }

    #[test]
    fn intrinsic_left_snapshot_updates_only_its_row_and_retries_without_clobbering() {
        use d2_save::save_header::SavedSkillSelection;

        const SELECTIONS: [u8; 16] = [
            0x36, 0xa0, 0x34, 0x12, // Active left, including an opaque item word.
            0x38, 0, 0, 0, // Active right.
            0x40, 0x80, 2, 1, // Swap-left.
            0xff, 0xff, 0xef, 0xbe, // Swap-right.
        ];
        let mut contents = baseline();
        contents[0x78..0x88].copy_from_slice(&SELECTIONS);
        let sum = checksum(&contents);
        contents[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        let hotkeys = Hotkeys::read(&contents).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.d2s");
        let output = directory.path().join("left-selection.d2s");
        fs::write(&source, &contents).unwrap();
        let source_file = File::open(&source).unwrap();
        let mut snapshot = CharacterSnapshot::open(&source, &source_file, &output).unwrap();
        let error = snapshot
            .write_with_intrinsic_selections(
                &contents,
                &hotkeys,
                IntrinsicSkills {
                    left: Some(0x1000),
                    right: None,
                },
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!output.exists());
        assert!(snapshot.accepts_changes());

        fs::write(&output, b"other writer").unwrap();
        let error = snapshot
            .write_with_intrinsic_selections(
                &contents,
                &hotkeys,
                IntrinsicSkills {
                    left: Some(0x0123),
                    right: None,
                },
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&output).unwrap(), b"other writer");
        assert!(snapshot.accepts_changes());
        fs::remove_file(&output).unwrap();

        let now = UNIX_EPOCH + Duration::from_secs(123);
        snapshot
            .write_snapshot_at(
                &contents,
                &hotkeys,
                now,
                SaveTarget::LocalSnapshotWithIntrinsicSelections {
                    selections: IntrinsicSkills {
                        left: Some(0x0123),
                        right: None,
                    },
                },
            )
            .unwrap();
        let saved = fs::read(&output).unwrap();
        let mut expected = contents.clone();
        expected[0x78..0x7c].copy_from_slice(&[0x23, 1, 0, 0]);
        expected[SAVE_TIME].copy_from_slice(&123_i32.to_le_bytes());
        let sum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(saved, expected);
        assert_eq!(&saved[SAVE_CHECKSUM], &0xda1c_fc4e_u32.to_le_bytes());
        let saved_header = SaveHeader::parse(&saved).unwrap();
        assert_eq!(
            saved_header.selected_skills[0],
            SavedSkillSelection {
                skill_word: 0x0123,
                item_index: 0
            }
        );
        let source_header = SaveHeader::parse(&contents).unwrap();
        assert_eq!(
            saved_header.selected_skills[1..],
            source_header.selected_skills[1..]
        );
        assert!(!snapshot.accepts_changes());

        snapshot
            .write_with_intrinsic_selections(
                &contents,
                &hotkeys,
                IntrinsicSkills {
                    left: Some(0x0124),
                    right: None,
                },
            )
            .unwrap();
        assert_eq!(fs::read(&output).unwrap(), saved);
        assert_eq!(fs::read(source).unwrap(), contents);
    }

    #[test]
    fn timestamp_updates_only_time_and_checksum_with_the_time32_limit() {
        let source = baseline();
        let hotkeys = Hotkeys::read(&source).unwrap().image();
        for (seconds, expected) in [(0, 0_i32), (TIME32_MAX, 0x7fff_d27f), (TIME32_MAX + 1, -1)] {
            let snapshot = save_at(
                &source,
                &hotkeys,
                UNIX_EPOCH + Duration::from_secs(seconds),
                SaveTarget::LocalSnapshot, None,
            )
            .unwrap();
            assert_eq!(&snapshot[SAVE_TIME], &expected.to_le_bytes());
            assert_eq!(SaveHeader::parse(&snapshot), SaveHeader::parse(&source));
            for (index, (before, after)) in source.iter().zip(&snapshot).enumerate() {
                if !SAVE_CHECKSUM.contains(&index) && !SAVE_TIME.contains(&index) {
                    assert_eq!(before, after, "offset {index:#x}");
                }
            }
        }
        assert!(
            save_at(
                &source,
                &hotkeys,
                UNIX_EPOCH - Duration::from_secs(1),
                SaveTarget::LocalSnapshot, None
            )
            .is_err()
        );
        assert!(
            save_at(
                &source[..8],
                &hotkeys,
                UNIX_EPOCH,
                SaveTarget::LocalSnapshot, None
            )
            .is_err()
        );
    }

    #[test]
    fn snapshot_seals_the_changed_hotkey_and_preserves_the_other_bytes() {
        use d2_gs::d2gs_messages::c2s::BindHotkey;

        let source = baseline();
        let mut hotkeys = Hotkeys::read(&source).unwrap();
        assert!(hotkeys.bind(
            &BindHotkey {
                skill: 54,
                left: true,
                hotkey: 2,
                item_id: u32::MAX,
            },
            400,
            |skill| skill == 54,
        ));
        let snapshot = save_at(
            &source,
            &hotkeys.image(),
            UNIX_EPOCH,
            SaveTarget::LocalSnapshot, None,
        )
        .unwrap();
        let mut expected = source;
        expected[0x40..0x44].copy_from_slice(&[54, 0x80, 0, 0]);
        expected[SAVE_TIME].fill(0);
        let expected_checksum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&expected_checksum.to_le_bytes());
        assert_eq!(snapshot, expected);
        assert!(SaveHeader::parse(&snapshot).is_ok());
    }

    #[test]
    fn realm_stamps_time_ex_only_on_a_changed_hotkey_save() {
        let mut source = baseline();
        source[SAVE_TIME_EX].fill(0);
        let source_checksum = checksum(&source);
        source[SAVE_CHECKSUM].copy_from_slice(&source_checksum.to_le_bytes());
        assert!(SaveHeader::parse(&source).is_ok());

        let captured_at = UNIX_EPOCH + Duration::from_secs(100);
        let mut hotkeys = *read_image(&source).unwrap();
        assert!(
            save_hotkey_image_at(&source, &hotkeys, captured_at)
                .unwrap()
                .is_none()
        );

        hotkeys[..4].copy_from_slice(&[54, 0x80, 0, 0]);
        let saved = save_hotkey_image_at(&source, &hotkeys, captured_at)
            .unwrap()
            .unwrap();
        let mut expected = source.clone();
        expected[0x38..0x3c].copy_from_slice(&[54, 0x80, 0, 0]);
        expected[SAVE_TIME].copy_from_slice(&100_i32.to_le_bytes());
        expected[SAVE_TIME_EX].fill(0xff);
        let expected_checksum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&expected_checksum.to_le_bytes());
        assert_eq!(saved, expected);
        assert!(SaveHeader::parse(&saved).is_ok());

        let later = UNIX_EPOCH + Duration::from_secs(200);
        assert!(
            save_hotkey_image_at(&saved, &hotkeys, later)
                .unwrap()
                .is_none()
        );

        let local = save_at(&source, &hotkeys, captured_at, SaveTarget::LocalSnapshot, None).unwrap();
        expected[SAVE_TIME_EX].fill(0);
        let expected_checksum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&expected_checksum.to_le_bytes());
        assert_eq!(local, expected);
        assert!(SaveHeader::parse(&local).is_ok());
    }

    #[test]
    fn realm_images_compare_against_acknowledged_hotkeys_even_after_return_to_login() {
        use d2_gs::d2gs_messages::c2s::BindHotkey;

        use super::super::RealmSaveImage;

        let mut source = baseline();
        let slot = 0x40..0x44;
        source[slot.clone()].copy_from_slice(&[54, 0x80, 0, 0]);
        let source_checksum = checksum(&source);
        source[SAVE_CHECKSUM].copy_from_slice(&source_checksum.to_le_bytes());
        let mut hotkeys = Hotkeys::read(&source).unwrap();
        let checkpoint_at = UNIX_EPOCH + Duration::from_secs(100);
        let terminal_at = UNIX_EPOCH + Duration::from_secs(200);
        let login_image = RealmSaveImage::from_fixture_records(hotkeys.image());
        assert!(
            login_image
                .seal_against(&source, checkpoint_at)
                .unwrap()
                .is_none()
        );

        let mut command = BindHotkey {
            skill: 54,
            left: false,
            hotkey: 2,
            item_id: u32::MAX,
        };
        assert!(hotkeys.bind(&command, 400, |_| true));
        let checkpoint_image = RealmSaveImage::from_fixture_records(hotkeys.image());

        command.left = true;
        assert!(hotkeys.bind(&command, 400, |_| true));
        let terminal_image = RealmSaveImage::from_fixture_records(hotkeys.image());
        assert!(
            terminal_image
                .seal_against(&source, terminal_at)
                .unwrap()
                .is_none()
        );

        let checkpoint = checkpoint_image
            .seal_against(&source, checkpoint_at)
            .unwrap()
            .unwrap();
        assert_eq!(&checkpoint[slot], &[54, 0, 0, 0]);
        assert_eq!(&checkpoint[SAVE_TIME], &100_i32.to_le_bytes());
        assert!(SaveHeader::parse(&checkpoint).is_ok());
        assert!(
            checkpoint_image
                .seal_against(&checkpoint, terminal_at)
                .unwrap()
                .is_none()
        );

        let restored = terminal_image
            .seal_against(&checkpoint, terminal_at)
            .unwrap()
            .unwrap();
        let mut expected = source;
        expected[SAVE_TIME].copy_from_slice(&200_i32.to_le_bytes());
        expected[SAVE_TIME_EX].fill(0xff);
        let expected_checksum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&expected_checksum.to_le_bytes());
        assert_eq!(restored, expected);
        assert!(SaveHeader::parse(&restored).is_ok());
    }

    #[test]
    fn realm_seals_different_hotkeys_even_when_the_save_checksum_matches() {
        let mut source = baseline();
        source[SAVE_TIME].copy_from_slice(&100_i32.to_le_bytes());
        source[SAVE_TIME_EX].fill(0xff);
        source[0x38..0x40].copy_from_slice(&[36, 0, 0, 0, 54, 0, 0, 0]);
        let stored_checksum = checksum(&source);
        source[SAVE_CHECKSUM].copy_from_slice(&stored_checksum.to_le_bytes());

        let mut hotkeys = *read_image(&source).unwrap();
        // For these adjacent records, +1 before four rotations cancels -16.
        hotkeys[..8].copy_from_slice(&[37, 0, 0, 0, 38, 0, 0, 0]);
        let mut expected = source.clone();
        expected[HOTKEYS].copy_from_slice(&hotkeys);
        assert_eq!(checksum(&expected), stored_checksum);

        let captured_at = UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(
            save_hotkey_image_at(&source, &hotkeys, captured_at).unwrap(),
            Some(expected)
        );
    }

    #[test]
    fn snapshot_keeps_its_lock_and_publishes_once_without_clobbering() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.d2s");
        let output = directory.path().join("snapshot.d2s");
        let contents = baseline();
        let hotkeys = Hotkeys::read(&contents).unwrap();
        fs::write(&source, &contents).unwrap();
        let source_file = File::open(&source).unwrap();
        let mut snapshot = CharacterSnapshot::open(&source, &source_file, &output).unwrap();
        assert!(CharacterSnapshot::open(&source, &source_file, &output).is_err());
        assert!(!output.exists());

        fs::write(&output, b"other writer").unwrap();
        assert!(snapshot.write_at(&contents, &hotkeys, UNIX_EPOCH).is_err());
        assert_eq!(fs::read(&output).unwrap(), b"other writer");
        fs::remove_file(&output).unwrap();

        snapshot.write_at(&contents, &hotkeys, UNIX_EPOCH).unwrap();
        let first = save_at(
            &contents,
            &hotkeys.image(),
            UNIX_EPOCH,
            SaveTarget::LocalSnapshot, None,
        )
        .unwrap();
        assert_eq!(fs::read(&output).unwrap(), first);
        let later = UNIX_EPOCH + Duration::from_secs(100);
        snapshot.write_at(&contents, &hotkeys, later).unwrap();
        assert_eq!(fs::read(&output).unwrap(), first);

        fs::remove_file(&output).unwrap();
        snapshot.write_at(&contents, &hotkeys, later).unwrap();
        assert!(!output.exists());
        assert_eq!(fs::read(source).unwrap(), contents);
    }

    #[test]
    fn explicit_stat_snapshot_rejects_an_invalid_edit_and_can_retry() {
        use d2_save::{save_sections::{CountedCharacterSections, SAVED_SKILL_COUNT_OFFSET, STATS_OFFSET}};
        use d2_tables::table::Table;
        use d2_gs::d2gs_messages::c2s::BindHotkey;

        const BEFORE: &[u8] = b"gf\x00\x54\x08\x50\xc2\xff";
        const AFTER: &[u8] = b"gf\x00\x9a\x08\x50\xc2\xff";
        const SUFFIX: &[u8] = b"if\x05JM\0\0JM\0\0jfkf\0opaque";
        let schema = SavedStatSchema::from_table(&Table::parse(
            "itemstatcost.txt",
            b"ID\tCSvBits\tCSvParam\n0\t10\t0\n1\t10\t0\n",
        ))
        .unwrap();
        let mut contents = baseline();
        contents.resize(STATS_OFFSET, 0);
        contents[SAVED_SKILL_COUNT_OFFSET] = 1;
        contents.extend_from_slice(BEFORE);
        contents.extend_from_slice(SUFFIX);
        let len = contents.len() as u32;
        contents[8..12].copy_from_slice(&len.to_le_bytes());
        let sum = checksum(&contents);
        contents[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());

        let mut hotkeys = Hotkeys::read(&contents).unwrap();
        assert!(hotkeys.bind(
            &BindHotkey {
                skill: 54,
                left: true,
                hotkey: 2,
                item_id: u32::MAX
            },
            400,
            |skill| skill == 54,
        ));

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.d2s");
        let output = directory.path().join("snapshot.d2s");
        fs::write(&source, &contents).unwrap();
        let source_file = File::open(&source).unwrap();
        let mut snapshot = CharacterSnapshot::open(&source, &source_file, &output).unwrap();
        let error = snapshot
            .write_with_stat(&contents, &hotkeys, &schema, 0, 1 << 10)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!output.exists());
        assert_eq!(fs::read(&source).unwrap(), contents);

        let now = UNIX_EPOCH + Duration::from_secs(123);
        snapshot
            .write_snapshot_at(
                &contents,
                &hotkeys,
                now,
                SaveTarget::LocalSnapshotWithStat {
                    schema: &schema,
                    id: 0,
                    packed_value: 77,
                },
            )
            .unwrap();
        let saved = fs::read(&output).unwrap();
        let mut expected = contents.clone();
        let suffix_offset = STATS_OFFSET + BEFORE.len();
        expected[STATS_OFFSET..suffix_offset].copy_from_slice(AFTER);
        expected[0x40..0x44].copy_from_slice(&[54, 0x80, 0, 0]);
        expected[SAVE_TIME].copy_from_slice(&123_i32.to_le_bytes());
        let sum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(saved, expected);
        assert_eq!(&saved[suffix_offset..], SUFFIX);
        assert!(SaveHeader::parse(&saved).is_ok());
        let sections = CountedCharacterSections::parse(&saved, |id| schema.widths(id)).unwrap();
        assert_eq!(
            sections
                .stats
                .iter()
                .map(|stat| (stat.id, stat.param, stat.value))
                .collect::<Vec<_>>(),
            [(0, 0, 77), (1, 0, 37)]
        );
        assert_eq!(sections.skill_ranks, &[5]);
        assert_eq!(sections.items_offset, suffix_offset + 3);
        assert_eq!(fs::read(&source).unwrap(), contents);

        let unchanged_output = directory.path().join("unchanged.d2s");
        let mut unchanged =
            CharacterSnapshot::open(&source, &source_file, &unchanged_output).unwrap();
        unchanged
            .write_snapshot_at(
                &contents,
                &hotkeys,
                now,
                SaveTarget::LocalSnapshotWithStat {
                    schema: &schema,
                    id: 0,
                    packed_value: 42,
                },
            )
            .unwrap();
        let saved = fs::read(unchanged_output).unwrap();
        assert_eq!(
            saved,
            save_at(&contents, &hotkeys.image(), now, SaveTarget::LocalSnapshot, None).unwrap()
        );
    }

    #[test]
    fn explicit_item_snapshot_seals_the_inserted_record_and_retries_without_clobbering() {
        use d2_save::{item_save::read_validated_player_items, save_sections::{CountedCharacterSections, SAVED_SKILL_COUNT_OFFSET, STATS_OFFSET}};
        use d2_tables::table::Table;
        use d2_gs::d2gs_messages::c2s::BindHotkey;

        use super::super::LOCAL_SAVE_LIMIT;

        const EXISTING_ITEM: &[u8; 14] = b"JM\x10\0\xa0\0\x65\0\x28\x82\x17\xa7\x07\x02";
        const APPENDED_ITEM: &[u8; 14] = b"JM\x10\0\xa0\0\x65\0\x24\x82\x17\xa7\x07\x02";
        const APPENDED_BAG: &[u8; 14] = b"JM\x10\0\xa0\0\x65\0\x46\x82\x17\xa7\x07\x02";
        const APPENDED_HELD: &[u8; 14] = b"JM\x10\0\xa0\0\x65\x10\x46\x80\x17\xa7\x07\x02";
        const SECOND_ITEM: &[u8; 14] = b"JM\x10\0\xa0\0\x65\0\x2c\x82\x17\xa7\x07\x02";
        const MOVED_BAG_ITEM: &[u8; 14] = b"JM\x10\0\xa0\0\x65\0\x2e\x82\x17\xa7\x07\x02";
        const HELD_FIRST: &[u8; 14] = b"JM\x10\0\xa0\0\x65\x10\x28\x80\x17\xa7\x07\x02";
        const HELD_SECOND: &[u8; 14] = b"JM\x10\0\xa0\0\x65\x10\x2c\x80\x17\xa7\x07\x02";
        const BEFORE_STATS: &[u8] = b"gf\x00\x54\xf8\x0f";
        const AFTER_STATS: &[u8] = b"gf\x00\x9a\xf8\x0f";
        let stat_cost = Table::parse(
            "itemstatcost.txt",
            b"ID\tStat\tSave Bits\tCSvBits\n0\tstrength\t0\t10\n",
        );
        let schema = SavedStatSchema::from_table(&stat_cost).unwrap();
        let types = Table::parse("itemtypes.txt", b"Code\tEquiv1\tEquiv2\nother\t\t\n");
        let empty = Table::parse("unused items", b"code\ttype\n");
        let misc = Table::parse(
            "misc.txt",
            b"code\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\nxqz\tother\t1\t1\t1\t0\t0\t0\n",
        );
        let tables =
            ItemSaveTables::from_tables(&stat_cost, &types, &empty, &empty, &misc).unwrap();
        let item = StoredCompactItem {
            code: *b"xqz ",
            format: 101,
            x: 2,
            y: 1,
        };

        let mut contents = baseline();
        contents.resize(STATS_OFFSET, 0);
        contents[36] = 0x20;
        contents[SAVED_SKILL_COUNT_OFFSET] = 0;
        contents[0x38..0x88].fill(0);
        // Leave the hireling identity at 0xaf empty because the tail lacks the 'JM' item list
        // required for a saved hireling.
        contents[0xaf..0xbf].fill(0);
        contents[0x40..0x44].copy_from_slice(&[54, 0x80, 1, 0]);
        contents.extend_from_slice(BEFORE_STATS);
        contents.extend_from_slice(b"if");
        let inventory_start = contents.len();
        contents.extend_from_slice(b"JM\x02\0");
        let first = contents.len()..contents.len() + EXISTING_ITEM.len();
        contents.extend_from_slice(EXISTING_ITEM);
        let second = contents.len()..contents.len() + SECOND_ITEM.len();
        contents.extend_from_slice(SECOND_ITEM);
        let inventory_end = contents.len();
        contents.extend_from_slice(b"JM\0\0jfkf\0opaque");
        contents.resize(LOCAL_SAVE_LIMIT - APPENDED_ITEM.len(), 0xa5);
        let length = contents.len() as u32;
        contents[8..12].copy_from_slice(&length.to_le_bytes());
        let sum = checksum(&contents);
        contents[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());

        let mut hotkeys = Hotkeys::read(&contents).unwrap();
        assert!(hotkeys.bind(
            &BindHotkey {
                skill: 54,
                left: true,
                hotkey: 2,
                item_id: u32::MAX
            },
            400,
            |skill| skill == 54,
        ));

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.d2s");
        let output = directory.path().join("snapshot.d2s");
        fs::write(&source, &contents).unwrap();
        let source_file = File::open(&source).unwrap();
        let mut snapshot = CharacterSnapshot::open(&source, &source_file, &output).unwrap();
        let error = snapshot
            .write_with_item(
                &contents,
                &hotkeys,
                &schema,
                &tables,
                item,
                LOCAL_SAVE_LIMIT - 1,
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("appended save exceeds"));
        assert!(!output.exists());

        fs::write(&output, b"other writer").unwrap();
        assert!(
            snapshot
                .write_with_item(
                    &contents,
                    &hotkeys,
                    &schema,
                    &tables,
                    item,
                    LOCAL_SAVE_LIMIT,
                )
                .is_err()
        );
        assert_eq!(fs::read(&output).unwrap(), b"other writer");
        fs::remove_file(&output).unwrap();

        let now = UNIX_EPOCH + Duration::from_secs(123);
        snapshot
            .write_snapshot_at(
                &contents,
                &hotkeys,
                now,
                SaveTarget::LocalSnapshotWithInventory {
                    schema: &schema,
                    tables: &tables,
                    edits: InventorySnapshotEdits {
                        moves: &[],
                        append: Some(InventorySnapshotAppend::stored(item)),
                        stat: None,
                    },
                    max_save_len: LOCAL_SAVE_LIMIT,
                },
            )
            .unwrap();
        let written = fs::read(&output).unwrap();
        let mut expected = contents.clone();
        expected.splice(inventory_end..inventory_end, APPENDED_ITEM.iter().copied());
        expected[8..12].copy_from_slice(&(LOCAL_SAVE_LIMIT as u32).to_le_bytes());
        expected[inventory_start + 2..inventory_start + 4].copy_from_slice(&3_u16.to_le_bytes());
        expected[0x40..0x44].copy_from_slice(&[54, 0x80, 0, 0]);
        expected[SAVE_TIME].copy_from_slice(&123_i32.to_le_bytes());
        let sum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(written, expected);
        assert_eq!(
            &written[inventory_end + APPENDED_ITEM.len()..],
            &contents[inventory_end..]
        );
        assert!(SaveHeader::parse(&written).is_ok());
        let sections = CountedCharacterSections::parse(&written, |id| schema.widths(id)).unwrap();
        let items = read_validated_player_items(&written, sections.items_offset, &tables).unwrap();
        assert_eq!(items.records.len(), 3);
        let appended = &items.records[2];
        assert_eq!(
            appended.bytes,
            inventory_end..inventory_end + APPENDED_ITEM.len()
        );
        assert_eq!(appended.item.code, item.code);
        assert_eq!(
            (appended.item.x, appended.item.y, appended.item.page),
            (2, 1, 1)
        );

        snapshot
            .write_with_item(
                &contents,
                &hotkeys,
                &schema,
                &tables,
                item,
                LOCAL_SAVE_LIMIT,
            )
            .unwrap();
        let combined_output = directory.path().join("item-and-stat.d2s");
        let mut combined =
            CharacterSnapshot::open(&source, &source_file, &combined_output).unwrap();
        let error = combined
            .write_with_item_and_stat(
                &contents,
                &hotkeys,
                &schema,
                &tables,
                (item, Some((0, 1 << 10))),
                LOCAL_SAVE_LIMIT,
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("exceeds 10 bits"));
        assert!(!combined_output.exists());
        assert_eq!(fs::read(&source).unwrap(), contents);

        combined
            .write_snapshot_at(
                &contents,
                &hotkeys,
                now,
                SaveTarget::LocalSnapshotWithInventory {
                    schema: &schema,
                    tables: &tables,
                    edits: InventorySnapshotEdits {
                        moves: &[],
                        append: Some(InventorySnapshotAppend::stored(item)),
                        stat: Some((0, 77)),
                    },
                    max_save_len: LOCAL_SAVE_LIMIT,
                },
            )
            .unwrap();
        let combined_bytes = fs::read(combined_output).unwrap();
        expected[STATS_OFFSET..STATS_OFFSET + AFTER_STATS.len()].copy_from_slice(AFTER_STATS);
        let sum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(combined_bytes, expected);
        assert!(SaveHeader::parse(&combined_bytes).is_ok());
        let sections =
            CountedCharacterSections::parse(&combined_bytes, |id| schema.widths(id)).unwrap();
        assert_eq!(sections.stats.len(), 1);
        assert_eq!((sections.stats[0].id, sections.stats[0].value), (0, 77));

        let moves = [
            SavedCompactRootEdit {
                record_index: 0,
                source_range: first.clone(),
                source_record: &contents[first.clone()],
                placement: SavedCompactPlacement::Cursor { x: 4, y: 1 },
            },
            SavedCompactRootEdit {
                record_index: 1,
                source_range: second.clone(),
                source_record: &contents[second.clone()],
                placement: SavedCompactPlacement::Bag { x: 7, y: 1 },
            },
        ];
        let edits = || InventorySnapshotEdits {
            moves: &moves,
            append: Some(InventorySnapshotAppend::stored(item)),
            stat: Some((0, 77)),
        };
        let moved_output = directory.path().join("moved.d2s");
        let mut moved = CharacterSnapshot::open(&source, &source_file, &moved_output).unwrap();
        let original_bindings = Hotkeys::read(&contents).unwrap();
        let attachment_error = moved
            .write_with_inventory(
                &contents,
                &original_bindings,
                &schema,
                &tables,
                edits(),
                LOCAL_SAVE_LIMIT,
            )
            .unwrap_err();
        assert!(attachment_error.to_string().contains("item attachments"));
        assert!(!moved_output.exists());
        assert!(moved.accepts_changes());

        moved
            .write_snapshot_at(
                &contents,
                &hotkeys,
                now,
                SaveTarget::LocalSnapshotWithInventory {
                    schema: &schema,
                    tables: &tables,
                    edits: edits(),
                    max_save_len: LOCAL_SAVE_LIMIT,
                },
            )
            .unwrap();
        let moved_bytes = fs::read(moved_output).unwrap();
        let records = [
            MOVED_BAG_ITEM.as_slice(),
            APPENDED_ITEM.as_slice(),
            HELD_FIRST.as_slice(),
        ]
        .concat();
        expected[first.start..inventory_end + APPENDED_ITEM.len()].copy_from_slice(&records);
        let sum = checksum(&expected);
        expected[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(moved_bytes, expected);
        assert!(SaveHeader::parse(&moved_bytes).is_ok());
        assert!(!moved.accepts_changes());

        let appended = inventory_end..inventory_end + APPENDED_ITEM.len();
        let acquired_bag = prepare_inventory_draft(
            &contents,
            &original_bindings.image(),
            &schema,
            &tables,
            &[],
            Some(InventorySnapshotAppend {
                item,
                placement: SavedCompactPlacement::Bag { x: 3, y: 2 },
            }),
            LOCAL_SAVE_LIMIT,
        )
        .unwrap();
        assert_eq!(&acquired_bag[0x40..0x44], &[54, 0x80, 1, 0]);
        assert_eq!(
            &acquired_bag[first.start..inventory_end],
            &contents[first.start..inventory_end]
        );
        assert_eq!(&acquired_bag[appended.clone()], APPENDED_BAG);
        assert_eq!(&acquired_bag[appended.end..], &contents[inventory_end..]);

        let mut attached_source = contents.clone();
        let selected_item = [56, 0, 2, 0];
        attached_source[0x7c..0x80].copy_from_slice(&selected_item);
        let sum = checksum(&attached_source);
        attached_source[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        let attached_path = directory.path().join("source-with-attachments.d2s");
        fs::write(&attached_path, &attached_source).unwrap();
        let attached_file = File::open(&attached_path).unwrap();

        let acquired_output = directory.path().join("acquired-held.d2s");
        let mut acquired =
            CharacterSnapshot::open(&attached_path, &attached_file, &acquired_output).unwrap();
        let pending_held = Some(InventorySnapshotAppend {
            item,
            placement: SavedCompactPlacement::Cursor { x: 3, y: 2 },
        });
        let acquired_edits = || InventorySnapshotEdits {
            moves: &[],
            append: pending_held,
            stat: Some((0, 77)),
        };
        let cursor_error = acquired
            .write_with_inventory(
                &attached_source,
                &original_bindings,
                &schema,
                &tables,
                InventorySnapshotEdits {
                    moves: &moves,
                    ..acquired_edits()
                },
                LOCAL_SAVE_LIMIT,
            )
            .unwrap_err();
        assert!(
            cursor_error
                .to_string()
                .contains("multiple saved cursor edits")
        );
        assert!(!acquired_output.exists());
        assert!(acquired.accepts_changes());

        fs::write(&acquired_output, b"other writer").unwrap();
        assert!(
            acquired
                .write_with_inventory(
                    &attached_source,
                    &original_bindings,
                    &schema,
                    &tables,
                    acquired_edits(),
                    LOCAL_SAVE_LIMIT,
                )
                .is_err()
        );
        assert_eq!(fs::read(&acquired_output).unwrap(), b"other writer");
        assert!(acquired.accepts_changes());
        fs::remove_file(&acquired_output).unwrap();

        acquired
            .write_snapshot_at(
                &attached_source,
                &original_bindings,
                now,
                SaveTarget::LocalSnapshotWithInventory {
                    schema: &schema,
                    tables: &tables,
                    edits: acquired_edits(),
                    max_save_len: LOCAL_SAVE_LIMIT,
                },
            )
            .unwrap();
        let acquired_bytes = fs::read(acquired_output).unwrap();
        let mut expected_acquired = combined_bytes;
        expected_acquired[0x40..0x44].copy_from_slice(&[54, 0x80, 1, 0]);
        expected_acquired[0x7c..0x80].copy_from_slice(&selected_item);
        expected_acquired[appended.clone()].copy_from_slice(APPENDED_HELD);
        let sum = checksum(&expected_acquired);
        expected_acquired[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(acquired_bytes, expected_acquired);
        assert!(SaveHeader::parse(&acquired_bytes).is_ok());
        assert!(!acquired.accepts_changes());
        assert_eq!(fs::read(&attached_path).unwrap(), attached_source);

        let acquired_after_bag_move = prepare_inventory_draft(
            &attached_source,
            &original_bindings.image(),
            &schema,
            &tables,
            &moves[1..],
            pending_held,
            LOCAL_SAVE_LIMIT,
        )
        .unwrap();
        assert_eq!(&acquired_after_bag_move[second.clone()], MOVED_BAG_ITEM);
        assert_eq!(&acquired_after_bag_move[appended.clone()], APPENDED_HELD);
        assert_eq!(&acquired_after_bag_move[0x7c..0x80], &selected_item);
        let sections =
            CountedCharacterSections::parse(&acquired_bytes, |id| schema.widths(id)).unwrap();
        let items =
            read_validated_player_items(&acquired_bytes, sections.items_offset, &tables).unwrap();
        assert_eq!(items.records.len(), 3);
        assert_eq!(items.records[2].bytes, appended);
        let held = &items.records[2].item;
        assert_eq!((held.mode, held.x, held.y, held.page), (4, 3, 2, 0));
        assert_eq!((sections.stats[0].id, sections.stats[0].value), (0, 77));

        // Re-appending behind a still-held original root does not move a carried item.
        let mut held_source = contents.clone();
        held_source[second.clone()].copy_from_slice(HELD_SECOND);
        let sum = checksum(&held_source);
        held_source[SAVE_CHECKSUM].copy_from_slice(&sum.to_le_bytes());
        let existing_cursor_error = prepare_inventory_draft(
            &held_source,
            read_image(&held_source).unwrap(),
            &schema,
            &tables,
            &[],
            pending_held,
            LOCAL_SAVE_LIMIT,
        )
        .unwrap_err();
        assert!(existing_cursor_error.to_string().contains("cursor"));
        let held = SavedCompactRootEdit {
            record_index: 1,
            source_range: second.clone(),
            source_record: &held_source[second.clone()],
            placement: SavedCompactPlacement::Cursor { x: 6, y: 1 },
        };
        let membership_error = prepare_inventory_draft(
            &held_source,
            read_image(&held_source).unwrap(),
            &schema,
            &tables,
            &[SavedCompactRootEdit {
                record_index: held.record_index,
                source_range: held.source_range.clone(),
                source_record: held.source_record,
                placement: SavedCompactPlacement::Bag { x: 6, y: 1 },
            }],
            pending_held,
            LOCAL_SAVE_LIMIT,
        )
        .unwrap_err();
        assert!(membership_error.to_string().contains("item attachments"));
        let draft = prepare_inventory_draft(
            &held_source,
            read_image(&held_source).unwrap(),
            &schema,
            &tables,
            &[held],
            Some(InventorySnapshotAppend::stored(item)),
            LOCAL_SAVE_LIMIT,
        )
        .unwrap();
        assert_eq!(&draft[0x40..0x44], &[54, 0x80, 1, 0]);
        assert_eq!(&draft[first], EXISTING_ITEM);
        assert_eq!(&draft[second], APPENDED_ITEM);
        assert_eq!(
            &draft[inventory_end..inventory_end + HELD_SECOND.len()],
            HELD_SECOND
        );
        assert_eq!(
            &draft[inventory_end + HELD_SECOND.len()..],
            &held_source[inventory_end..]
        );

        assert_eq!(fs::read(&output).unwrap(), written);
        assert_eq!(fs::read(&source).unwrap(), contents);
    }

    #[test]
    fn rejects_existing_output_and_lock_aliases_before_writing() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.d2s");
        let output = directory.path().join("snapshot.d2s");
        let contents = baseline();
        fs::write(&source, &contents).unwrap();
        let source_file = File::open(&source).unwrap();
        assert!(CharacterSnapshot::open(&source, &source_file, &source).is_err());
        assert!(CharacterSnapshot::open(&source, &source_file, directory.path()).is_err());
        fs::hard_link(&source, &output).unwrap();
        assert!(CharacterSnapshot::open(&source, &source_file, &output).is_err());
        fs::remove_file(&output).unwrap();
        fs::hard_link(&source, output.with_added_extension("lock")).unwrap();
        assert!(CharacterSnapshot::open(&source, &source_file, &output).is_err());
        assert!(!output.exists());
        assert_eq!(fs::read(source).unwrap(), contents);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_final_symlinks_for_output_and_lock() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.d2s");
        let output = directory.path().join("snapshot.d2s");
        let absent = directory.path().join("absent");
        fs::write(&source, baseline()).unwrap();
        let source_file = File::open(&source).unwrap();
        std::os::unix::fs::symlink(&absent, &output).unwrap();
        assert!(CharacterSnapshot::open(&source, &source_file, &output).is_err());
        fs::remove_file(&output).unwrap();
        let marker = save_layout_path(&output);
        std::os::unix::fs::symlink(&absent, &marker).unwrap();
        assert!(CharacterSnapshot::open(&source, &source_file, &output).is_err());
        assert!(CharacterSnapshot::open_paired(&output, DataKind::D2r, [&source, &source]).is_err());
        assert_eq!(fs::read_link(&marker).unwrap(), absent);
        fs::remove_file(&marker).unwrap();
        std::os::unix::fs::symlink(&absent, output.with_added_extension("lock")).unwrap();
        assert!(CharacterSnapshot::open(&source, &source_file, &output).is_err());
        assert!(!absent.exists());
    }
}
