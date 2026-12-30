//! `serve-tcpip`: one open game for direct TCP/IP clients, without a realm. The first client
//! creates the game (0x67) or the host creates it from its own settings; later clients join it
//! (0x68). Every client uploads its character (0x6C) and gets each save of it back in 0xB3
//! parts. All players share one live world, run by the multi-peer host.
//!
//! The data is read once ([`Preloaded`]); each game ([`serve_session`]) builds its own world
//! from it, so one process can host one game after another.

use std::{
    collections::BTreeMap,
    io,
    net::{SocketAddr, TcpListener},
    num::NonZeroU32,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU32, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::Instant,
};

use crate::admission::{Admission, Tables};

use d2_gs::{
    d2r::{Profile, ALL_CAPABILITIES},
    d2gs_messages::{ServerMessage, c2s, s2c},
    open_game::{CLIENT_VERSION, D2R_UPLOAD_LIMIT, OPEN_GAME_ID},
    system_error::code,
};

#[cfg(test)]
use crate::{character::CharacterAdmission, egress::flush::GameType};
use crate::{
    character::{
        PreparedCharacterTables, native_load::NativeTables,
        live_world::{DebugCommand, DebugReply, LiveData, LiveSave, LiveWorld},
    },
    data_source::DataRoot,
    host::StopHandle,
    multi_peer::{
        self, AuthorizedPeer, ConnectionId, MAX_REALM_SEATS, MultiPeerApplication, OpenClaim,
        OpenLogon, PERIODIC_SAVE_FRAMES, Peer, PeerIdentity, PeerInput, PeerReply,
    },
    realm::{
        LiveGameSettings, LiveRealm, PRELOADED_DIFFICULTY, PRELOADED_EDITION, PRELOADED_EXPANSION,
        SEAT_IDENTITIES, build_world_for,
    },
    save_transfer::{SaveTransfer, UploadGameSpec, receive_uploaded_save},
    session::{ApplicationLoad, JoinTicket, NO_NETWORK_SAVE, RealmCatalogue},
    transport::Compression,
};

/// Arena flags retained from the create request.
const KEPT_ARENA_FLAGS: u32 = 0x0031_79C7;
const ARENA_ARENA_LEVEL: u32 = 0x0000_0002;
const ARENA_CLIENT_UPDATE: u32 = 0x0000_0004;
const ARENA_HARDCORE: u32 = 0x0000_0800;
const ARENA_EXPANSION: u32 = 0x0010_0000;
const ARENA_LADDER: u32 = 0x0020_0000;
/// Host types accepted in an open game's create request.
const OPEN_BATTLE_NET_HOST: u8 = 1;
const LAN_HOST: u8 = 2;
/// Character name and game name fields hold a NUL within this many bytes.
const NAME_FIELD: usize = 16;
/// Locale 0x0E is valid for creation but excluded from joins.
const LAST_CREATE_LOCALE: i8 = 0x0E;
const JOIN_LOCALES: u8 = 0x0E;
const CLASS_COUNT: u8 = 7;
const HIGHEST_DIFFICULTY: u8 = 2;
/// The server token of the server's first game, the id of its 0xB2 row.
const FIRST_SERVER_TOKEN: u16 = 1;
const GAME_LIST_NAME_BYTES: usize = 48;

/// The settings of a game the host creates itself, before any client connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedGame {
    /// The name of its game-list row, 1 to 15 bytes.
    pub name: Vec<u8>,
    pub difficulty: u8,
    pub expansion: bool,
    pub hardcore: bool,
    /// Native D2R v105 edition (`1` Classic, `2` Expansion, `3` Reign of the Warlock).
    /// Ignored in non-native modes.
    pub edition: u8,
    /// Whether to check for an eligible native creator. Classic ignores both settings.
    pub terror_zones: bool,
    /// Optional character selected by a native launcher before accepting connections.
    pub terror_creator: Option<Vec<u8>>,
}

pub struct Config {
    /// `--data-dir` and `--data`: the installed data of the game's world and characters.
    pub data_root: DataRoot,
    /// `-ip`: where the host listens.
    pub listen: SocketAddr,
    /// `--seats`: players in the game, at most eight.
    pub seats: usize,
    /// `--game-seed`: the forced game seed; `None` rolls from the clock.
    pub game_seed: Option<u32>,
    /// `--game-name` with `--difficulty`, `--hardcore`, `--classic`: the host creates the game
    /// itself. Without it the first client's 0x67 creates it.
    pub hosted: Option<HostedGame>,
}

/// One game of a [`Preloaded`] host: its seats, its seed and who creates it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// Players in the game, one to eight.
    pub seats: usize,
    /// The forced game seed; `None` rolls from the clock.
    pub game_seed: Option<u32>,
    /// The host creates the game itself with these settings, and builds its world before the
    /// host listens. Without it the first client's 0x67 creates the game.
    pub hosted: Option<HostedGame>,
}

impl Session {
    fn check(&self) -> io::Result<()> {
        if !(1..=MAX_REALM_SEATS).contains(&self.seats) {
            return Err(invalid_input("an open game has one to eight seats"));
        }
        if self
            .hosted
            .as_ref()
            .is_some_and(|hosted| hosted.difficulty > HIGHEST_DIFFICULTY)
        {
            return Err(invalid_input("the difficulty is 0, 1 or 2"));
        }
        Ok(())
    }
}

/// How a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// The host stopped the game and attempted a final save for each player.
    Stopped,
    /// The client that created the game left, which ends it for everyone.
    CreatorLeft,
    /// The last player left a game without a client creator.
    LastPlayerLeft,
}

/// The settings of a game once it exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameReport {
    /// The game-list name, without its NUL padding.
    pub name: Vec<u8>,
    pub difficulty: u8,
    pub expansion: bool,
    pub hardcore: bool,
    pub edition: u8,
}

/// A player of the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerReport {
    /// The seat, from 0.
    pub seat: u16,
    /// The character name, without its NUL padding.
    pub name: Vec<u8>,
    /// The class of the logon request.
    pub class_id: u8,
}

/// How a player left the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaveCause {
    /// The client asked to leave (0x69).
    Left,
    /// The connection ended without a leave request.
    Dropped,
    /// The host dropped the client for its silence or its unsent data.
    TimedOut,
    /// The host disconnected the client for another reason.
    Disconnected,
    /// The game ended while the player was in it.
    Ended,
}

/// Why a save went to its player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveReason {
    /// Another player left: each remaining player is saved.
    Checkpoint,
    /// The save of every 8192nd game frame.
    Periodic,
    /// The player's own leave.
    Leave,
    /// The player died.
    Death,
    /// A quest asked for the save.
    Quest,
    /// The game ended.
    End,
}

/// What a session tells its host while it runs, on the frame loop's thread. Each method
/// ignores the event by default.
pub trait SessionEvents {
    /// The game exists: at the first client's 0x67, or before the host listens when the host
    /// creates it.
    fn game_created(&self, _game: &GameReport) {}
    /// A player's character loaded into the game.
    fn player_joined(&self, _player: &PlayerReport) {}
    /// A player whose character loaded left the game.
    fn player_left(&self, _player: &PlayerReport, _cause: LeaveCause) {}
    /// The last 0xB3 part of a save was handed to the player's connection.
    fn save_sent(&self, _name: &[u8], _bytes: usize, _reason: SaveReason) {}
    /// Runs the debug commands waiting for this frame, each with `run` for the player it names.
    /// Only a control host started with `--debug-commands` has any.
    fn debug_commands(&self, _run: &mut DebugRun<'_>) {}
    fn dev_chat_commands(&self) -> bool {
        false
    }
    #[cfg(test)]
    fn stage_frame(&self, _world: &mut LiveWorld) {}
}

/// Runs one debug command for the loaded player of a name (compared without case).
pub type DebugRun<'a> = dyn FnMut(&str, &DebugCommand) -> Result<DebugReply, String> + 'a;

/// A [`SessionEvents`] that ignores every event.
pub struct NoEvents;

impl SessionEvents for NoEvents {}

/// Where [`Preloaded::load`] spent its time, in milliseconds. The three parts load on their
/// own threads at the same time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreloadTimes {
    /// Opening the data and reading the character tables, the table compile included.
    pub character_tables: u64,
    /// The carried-item tables of the admissions, after the character tables.
    pub carried_items: u64,
    /// The data tables of the live world.
    pub live_data: u64,
    /// The data tables every act room set shares.
    pub world_tables: u64,
}

impl std::fmt::Display for PreloadTimes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "character tables {} ms, carried items {} ms, live data {} ms, world tables {} ms",
            self.character_tables, self.carried_items, self.live_data, self.world_tables
        )
    }
}

/// The data a TCP/IP host reads once: the character tables of its admissions and the data
/// tables of its worlds. The data root shares its reads ([`DataRoot::share_reads`]), so each
/// game's world reads the installed files from memory once another world read them.
pub struct Preloaded {
    data_root: DataRoot,
    data_build: Option<u32>,
    profile: Option<Profile>,
    tables: Tables,
    live: LiveData,
    /// Preloaded `data/global/excel/base/` live tables for native editions 1 (Classic) and 2 (Expansion).
    native_base_live: Option<LiveData>,
    times: PreloadTimes,
}

impl Preloaded {
    pub fn load(data_root: &DataRoot) -> io::Result<Self> {
        Self::load_with_stash(data_root, false)
    }

    pub fn load_with_stash(data_root: &DataRoot, shared_stash: bool) -> io::Result<Self> {
        if data_root.is_native_d2r() {
            let rotw_root = data_root.for_native_edition(3);
            let base_root = data_root.for_native_edition(1);
            rotw_root.share_reads();
            base_root.share_reads();
            let rotw_root = &rotw_root;
            let base_root = &base_root;
            return thread::scope(|scope| {
                let rotw_live = spawn_timed(scope, "d2-preload-live", || {
                    LiveData::load(rotw_root, PRELOADED_EXPANSION, PRELOADED_DIFFICULTY)
                })?;
                let rotw_world = spawn_timed(scope, "d2-preload-world", || {
                    LiveData::read_world_tables(rotw_root, PRELOADED_EXPANSION, PRELOADED_DIFFICULTY)
                })?;
                let base_live = spawn_timed(scope, "d2-preload-base-live", || {
                    LiveData::load(base_root, true, PRELOADED_DIFFICULTY)
                })?;
                let base_world_exp = spawn_timed(scope, "d2-preload-base-exp", || {
                    LiveData::read_world_tables(base_root, true, PRELOADED_DIFFICULTY)
                })?;
                let base_world_cls = spawn_timed(scope, "d2-preload-base-cls", || {
                    LiveData::read_world_tables(base_root, false, PRELOADED_DIFFICULTY)
                })?;
                let base_tables = spawn_timed(scope, "d2-preload-base-tables", || {
                    let mut archives = base_root.open(true).map_err(io::Error::other)?;
                    NativeTables::read(&mut archives).map(Arc::new)
                })?;
                let started = Instant::now();
                let mut archives = rotw_root.open(true).map_err(io::Error::other)?;
                let data_build = archives.data_build().map_err(io::Error::other)?;
                let profile = host_profile(rotw_root, data_build, shared_stash)?;
                let rotw_tables = Arc::new(NativeTables::read(&mut archives)?);
                let rotw_tables_ms = elapsed_millis(started);
                drop(archives);
                let (base_tables, base_tables_ms) = join_timed(base_tables)?;
                let (live, rotw_live_ms) = join_timed(rotw_live)?;
                let (base_live, base_live_ms) = join_timed(base_live)?;
                let ((), rotw_world_ms) = join_timed(rotw_world)?;
                let ((), base_exp_ms) = join_timed(base_world_exp)?;
                let ((), base_cls_ms) = join_timed(base_world_cls)?;
                Ok(Self {
                    data_root: rotw_root.clone(),
                    data_build,
                    profile,
                    tables: Tables::Native {
                        rotw: rotw_tables,
                        base: base_tables,
                    },
                    live,
                    native_base_live: Some(base_live),
                    times: PreloadTimes {
                        character_tables: rotw_tables_ms.max(base_tables_ms),
                        carried_items: 0,
                        live_data: rotw_live_ms.max(base_live_ms),
                        world_tables: rotw_world_ms.max(base_exp_ms).max(base_cls_ms),
                    },
                })
            });
        }
        data_root.share_reads();
        thread::scope(|scope| {
            let live = spawn_timed(scope, "d2-preload-live", || {
                LiveData::load(data_root, PRELOADED_EXPANSION, PRELOADED_DIFFICULTY)
            })?;
            let world = spawn_timed(scope, "d2-preload-world", || {
                LiveData::read_world_tables(data_root, PRELOADED_EXPANSION, PRELOADED_DIFFICULTY)
            })?;
            let started = Instant::now();
            let mut archives = data_root.open(true).map_err(io::Error::other)?;
            let data_build = archives.data_build().map_err(io::Error::other)?;
            let profile = host_profile(data_root, data_build, shared_stash)?;
            let tables = PreparedCharacterTables::read(&mut archives)?;
            let character_tables = elapsed_millis(started);
            let tables = Tables::Classic(tables.with_carried_items(&mut archives)?);
            let carried_items = elapsed_millis(started) - character_tables;
            drop(archives);
            let (live, live_data) = join_timed(live)?;
            let ((), world_tables) = join_timed(world)?;
            Ok(Self {
                data_root: data_root.clone(),
                data_build,
                profile,
                tables,
                live,
                native_base_live: None,
                times: PreloadTimes {
                    character_tables,
                    carried_items,
                    live_data,
                    world_tables,
                },
            })
        })
    }

    pub fn data_root(&self) -> &DataRoot {
        &self.data_root
    }

    /// The build the installed data names; `None` for the classic data, which names none.
    pub fn data_build(&self) -> Option<u32> {
        self.data_build
    }

    pub fn times(&self) -> PreloadTimes {
        self.times
    }

    fn live_for(&self, edition: u8) -> &LiveData {
        if self.data_root.is_native_d2r() && edition != 3
            && let Some(base) = &self.native_base_live
        {
            return base;
        }
        &self.live
    }

    /// The world of a game of `settings` built ahead of its session, with the seed draw the
    /// session would make ([`LiveWorld::create_game`] without a forced seed). A session that
    /// fits it ([`PreparedWorld::fits`]) starts from it as from its own build.
    pub(crate) fn prepare_world(&self, settings: LiveGameSettings) -> io::Result<PreparedWorld> {
        let root = self.data_root.for_native_edition(settings.edition);
        let world = LiveWorld::create_game(
            Some(self.live_for(settings.edition).clone()),
            &root,
            settings.expansion,
            settings.difficulty,
            settings.ladder,
            crate::seed::streams::FORCED_SEED_SENTINEL,
        )?;
        Ok(PreparedWorld { world, settings })
    }
}

/// A world built ahead of its session ([`Preloaded::prepare_world`]).
pub struct PreparedWorld {
    world: LiveWorld,
    settings: LiveGameSettings,
}

impl PreparedWorld {
    /// The session would build this world itself: it rolls its seed and builds for the same
    /// settings.
    pub fn fits(&self, session: &Session) -> bool {
        session.game_seed.is_none() && prebuilt_settings(session) == self.settings
    }

    /// The game's difficulty, expansion flag, and native edition.
    pub fn mode(&self) -> (u8, bool, u8) {
        (self.settings.difficulty, self.settings.expansion, self.settings.edition)
    }
}

/// Run `load` on a named thread of `scope`, with the milliseconds it took.
fn spawn_timed<'scope, T: Send + 'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    name: &str,
    load: impl FnOnce() -> io::Result<T> + Send + 'scope,
) -> io::Result<thread::ScopedJoinHandle<'scope, io::Result<(T, u64)>>> {
    thread::Builder::new().name(name.into()).spawn_scoped(scope, move || {
        let started = Instant::now();
        load().map(|loaded| (loaded, elapsed_millis(started)))
    })
}

fn join_timed<T>(handle: thread::ScopedJoinHandle<'_, io::Result<(T, u64)>>) -> io::Result<(T, u64)> {
    handle.join().map_err(|_| io::Error::other("reading the data panicked"))?
}

fn elapsed_millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A value another thread is still loading: the frame loop polls it, the threads that need it
/// wait for it. A load that failed stays failed.
pub struct Loading<T> {
    slot: Mutex<Option<Result<Arc<T>, String>>>,
    done: Condvar,
}

impl<T> Default for Loading<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
            done: Condvar::new(),
        }
    }
}

impl<T> Loading<T> {
    /// A value that is already loaded.
    pub fn loaded(value: Arc<T>) -> Self {
        Self {
            slot: Mutex::new(Some(Ok(value))),
            done: Condvar::new(),
        }
    }

    /// The end of the load: its value or why it failed.
    pub fn finish(&self, loaded: io::Result<T>) {
        *self.lock() = Some(loaded.map(Arc::new).map_err(|error| error.to_string()));
        self.done.notify_all();
    }

    /// The value once loaded; `None` while it loads.
    pub fn poll(&self) -> Option<io::Result<Arc<T>>> {
        self.lock().as_ref().map(Self::outcome)
    }

    /// The value, once loaded.
    pub fn wait(&self) -> io::Result<Arc<T>> {
        let mut slot = self.lock();
        loop {
            if let Some(loaded) = slot.as_ref() {
                return Self::outcome(loaded);
            }
            slot = self.done.wait(slot).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn outcome(loaded: &Result<Arc<T>, String>) -> io::Result<Arc<T>> {
        loaded.clone().map_err(io::Error::other)
    }

    fn lock(&self) -> MutexGuard<'_, Option<Result<Arc<T>, String>>> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The zone decision is independent of who can end the game. A pre-created
/// session can have a named founder without changing its last-player rule.
enum ZoneChoice {
    Off,
    AwaitingLogin(Option<Vec<u8>>),
    Creator(ConnectionId),
}

impl ZoneChoice {
    fn claim(&mut self, connection: ConnectionId, name: &[u8]) {
        if let Self::AwaitingLogin(expected) = self
            && expected.as_ref().is_none_or(|hero| hero.eq_ignore_ascii_case(name))
        {
            *self = Self::Creator(connection);
        }
    }
}

/// The one game of the host.
struct OpenGame {
    flags: s2c::GameFlags,
    expansion: bool,
    hardcore: bool,
    edition: u8,
    /// A creator's ordinary departure ends the game. Without a creator the last player
    /// ends it, including after a native save failure dropped the creator.
    creator: Option<ConnectionId>,
    zones: ZoneChoice,
    /// Only an open Battle.net creator takes priority when a quest selects a leaver.
    open_battle_net: bool,
}

struct Seat {
    peer: Peer,
    /// The character name, without its NUL padding.
    name: Vec<u8>,
    /// The client's save buffer: the upload, then each save file for its 0xB3 parts.
    transfer: SaveTransfer,
    /// Complete account file, held only until the matching character is validated.
    stash_upload: Option<Vec<u8>>,
    /// The uploaded character, checked at JoinAct, or the 0xB4 code that refuses it.
    admission: Option<Result<Admission, u32>>,
    unit_id: Option<NonZeroU32>,
    loaded: bool,
    /// The class of the logon request.
    class_id: u8,
    /// How the player leaves, once known.
    departure: Option<LeaveCause>,
    /// Why the save armed for 0xB3 was made, and its size.
    pending_save: Option<(SaveReason, usize)>,
    /// Keep the last valid image, but never finish or restart it after a failed replacement.
    native_save_failed: bool,
}

impl Seat {
    fn fail_native_save(&mut self, error: &io::Error) {
        eprintln!("peer {:?}: native save failed: {error}", self.peer.connection);
        self.native_save_failed = true;
        self.pending_save = None;
        self.departure = Some(LeaveCause::Dropped);
    }

    fn arm_save(
        &mut self,
        native: bool,
        reason: SaveReason,
        encoded: io::Result<Option<Vec<u8>>>,
    ) -> io::Result<()> {
        let result = encoded.and_then(|image| {
            let Some(save) = image else {
                if native {
                    return Err(io::Error::other("missing native save"));
                }
                return Ok(());
            };
            // The native transfer checks the size before replacing its previous bytes.
            if native {
                self.transfer.save_to_buffer_d2r(&save)
            } else {
                self.transfer.save_to_buffer(&save)
            }
            .map_err(|fault| {
                io::Error::new(io::ErrorKind::InvalidData, format!("save buffer: {fault:?}"))
            })?;
            self.pending_save = Some((reason, save.len()));
            Ok(())
        });
        if native && let Err(error) = &result {
            self.fail_native_save(error);
            return Ok(());
        }
        result
    }
}

struct TcpIpApplication<'a> {
    /// The data, which a client's JoinAct waits for.
    preloaded: &'a Loading<Preloaded>,
    profile: Option<Profile>,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    events: &'a dyn SessionEvents,
    seats: Vec<Seat>,
    game: Option<OpenGame>,
    /// The world builder waits for the game's settings.
    create: Option<SyncSender<LiveGameSettings>>,
    live: LiveRealm,
    next_unit_id: Arc<AtomicU32>,
    /// Game frame at the last tick.
    game_frame: u32,
    /// At least one loaded character has left this game.
    departed_player: bool,
    catalogue: Arc<Mutex<Option<s2c::GameListEntry>>>,
}

/// Bind, load the data and run the game until it ends. The listening line goes to standard
/// output once the world is ready.
pub fn serve(config: Config) -> io::Result<()> {
    serve_until(config, &StopHandle::default())
}

/// [`serve`] until the game ends or `stop` is requested. A stop sends 0xB0, the player's
/// save in 0xB3 parts and 0x06. A failed native save closes only that connection without 0x06.
pub fn serve_until(config: Config, stop: &StopHandle) -> io::Result<()> {
    serve_until_with_stash(config, stop, false)
}

pub fn serve_until_with_stash(config: Config, stop: &StopHandle, shared_stash: bool) -> io::Result<()> {
    serve_until_with_options(config, stop, shared_stash, None)
}

pub fn serve_until_with_options(
    config: Config,
    stop: &StopHandle,
    shared_stash: bool,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
) -> io::Result<()> {
    let listener = TcpListener::bind(config.listen)?;
    serve_on_with_options(
        listener,
        config,
        stop,
        &|listener| crate::host::announce(listener),
        None,
        shared_stash,
        realm_proof,
    )
}

/// [`serve`] on a bound listener, with an optional millisecond clock for the frame loop. The
/// host accepts clients while it reads the data: a client's JoinAct waits for the data and
/// the world, everything before it is answered at once.
#[doc(hidden)]
pub fn serve_on(
    listener: TcpListener,
    config: Config,
    stop: &StopHandle,
    ready: &(dyn Fn(&TcpListener) -> io::Result<()> + Sync),
    clock: Option<&(dyn Fn() -> u64 + Sync)>,
) -> io::Result<()> {
    serve_on_with_options(listener, config, stop, ready, clock, false, None)
}

#[doc(hidden)]
pub fn serve_on_with_proof(
    listener: TcpListener,
    config: Config,
    stop: &StopHandle,
    ready: &(dyn Fn(&TcpListener) -> io::Result<()> + Sync),
    clock: Option<&(dyn Fn() -> u64 + Sync)>,
    shared_stash: bool,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
) -> io::Result<()> {
    serve_on_with_options(listener, config, stop, ready, clock, shared_stash, realm_proof)
}

fn serve_on_with_options(
    listener: TcpListener,
    config: Config,
    stop: &StopHandle,
    ready: &(dyn Fn(&TcpListener) -> io::Result<()> + Sync),
    clock: Option<&(dyn Fn() -> u64 + Sync)>,
    shared_stash: bool,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
) -> io::Result<()> {
    let session = Session {
        seats: config.seats,
        game_seed: config.game_seed,
        hosted: config.hosted,
    };
    session.check()?;
    // Data that cannot be opened fail the host before it listens. The opened store goes back
    // to the shared root, where the load takes it.
    config.data_root.share_reads();
    let mut source = config.data_root.open(PRELOADED_EXPANSION).map_err(io::Error::other)?;
    // Select the wire profile before any greeting. The rest of the tables can
    // still load in parallel with a connection and its save upload.
    let build = if config.data_root.is_native_d2r() {
        source.data_build().map_err(io::Error::other)?
    } else {
        None
    };
    let profile = host_profile(&config.data_root, build, shared_stash)?;
    drop(source);
    let loading = Loading::default();
    let ended = thread::scope(|scope| {
        thread::Builder::new()
            .name("d2-tcpip-preload".into())
            .spawn_scoped(scope, || {
                let started = Instant::now();
                let loaded = Preloaded::load_with_stash(&config.data_root, shared_stash);
                if let Ok(preloaded) = &loaded {
                    eprintln!(
                        "data read in {} ms: {}",
                        elapsed_millis(started),
                        preloaded.times()
                    );
                }
                // Data that cannot be read end the game; its error is the host's.
                if loaded.is_err() {
                    stop.request_stop();
                }
                loading.finish(loaded);
            })?;
        serve_profile(
            &loading,
            listener,
            session,
            stop,
            ready,
            clock,
            &NoEvents,
            profile,
            realm_proof,
            || None,
        )
    });
    if let Some(Err(error)) = loading.poll() {
        return Err(error);
    }
    ended.map(drop)
}

/// The settings a session's world is built for before its game exists: the host's own game's,
/// or the preloaded ones for a game a client creates.
pub(crate) fn prebuilt_settings(session: &Session) -> LiveGameSettings {
    match &session.hosted {
        Some(hosted) => LiveGameSettings {
            expansion: hosted.expansion,
            difficulty: hosted.difficulty,
            ladder: false,
            edition: if matches!(hosted.edition, 1..=3) {
                hosted.edition
            } else {
                LiveGameSettings::default_edition(hosted.expansion)
            },
        },
        None => LiveGameSettings {
            expansion: PRELOADED_EXPANSION,
            difficulty: PRELOADED_DIFFICULTY,
            ladder: false,
            edition: PRELOADED_EDITION,
        },
    }
}

/// One game on preloaded data, on a bound listener, until it ends or `stop` is requested:
/// a fresh world from a fresh seed, with its own unit GUIDs, catalogue row and seats. `ready`
/// runs once the host accepts clients: at once, or after the game exists when the host creates
/// it. The data may still be loading ([`Loading`]); the world is built once it is there, and a
/// client's JoinAct waits for both. `prepared` is a world [`Preloaded::prepare_world`] built
/// for this session's [`prebuilt_settings`] without a forced seed; it stands in for the
/// session's own first build.
#[allow(clippy::too_many_arguments)]
pub fn serve_session(
    loading: &Loading<Preloaded>,
    listener: TcpListener,
    session: Session,
    stop: &StopHandle,
    ready: &(dyn Fn(&TcpListener) -> io::Result<()> + Sync),
    clock: Option<&(dyn Fn() -> u64 + Sync)>,
    events: &dyn SessionEvents,
    prepared: Option<PreparedWorld>,
) -> io::Result<SessionEnd> {
    serve_session_with_world(
        loading,
        listener,
        session,
        stop,
        ready,
        clock,
        events,
        None,
        move || prepared,
    )
}

/// Wait for a pending world on the builder thread so the listener can greet clients.
#[allow(clippy::too_many_arguments)]
pub(crate) fn serve_session_with_world(
    loading: &Loading<Preloaded>,
    listener: TcpListener,
    session: Session,
    stop: &StopHandle,
    ready: &(dyn Fn(&TcpListener) -> io::Result<()> + Sync),
    clock: Option<&(dyn Fn() -> u64 + Sync)>,
    events: &dyn SessionEvents,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    prepare: impl FnOnce() -> Option<PreparedWorld> + Send,
) -> io::Result<SessionEnd> {
    let loaded = loading.wait()?;
    let profile = loaded.profile;
    serve_profile(
        loading,
        listener,
        session,
        stop,
        ready,
        clock,
        events,
        profile,
        realm_proof,
        prepare,
    )
}

fn host_profile(root: &DataRoot, build: Option<u32>, shared_stash: bool) -> io::Result<Option<Profile>> {
    if root.is_native_d2r() {
        native_profile_with_stash(build, shared_stash).map(Some)
    } else if shared_stash {
        Err(invalid_input("--shared-stash requires --d2r"))
    } else {
        Ok(None)
    }
}

pub(crate) fn native_profile_with_stash(build: Option<u32>, shared_stash: bool) -> io::Result<Profile> {
    if !shared_stash {
        return native_profile(build);
    }
    let build = build.filter(|&build| build == 95032)
        .ok_or_else(|| invalid_input("--shared-stash requires D2R build 95032"))?;
    let profile = Profile::new(build, d2_gs::d2r::STASH_CAPABILITIES);
    profile.validate()?;
    Ok(profile)
}

pub(crate) fn native_profile(build: Option<u32>) -> io::Result<Profile> {
    let build = build.ok_or_else(|| invalid_input("missing native D2R build"))?;
    let profile = Profile::new(build, ALL_CAPABILITIES);
    profile.validate()?;
    Ok(profile)
}

#[allow(clippy::too_many_arguments)]
fn serve_profile(
    loading: &Loading<Preloaded>,
    listener: TcpListener,
    session: Session,
    stop: &StopHandle,
    ready: &(dyn Fn(&TcpListener) -> io::Result<()> + Sync),
    clock: Option<&(dyn Fn() -> u64 + Sync)>,
    events: &dyn SessionEvents,
    base_profile: Option<Profile>,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    prepare: impl FnOnce() -> Option<PreparedWorld> + Send,
) -> io::Result<SessionEnd> {
    session.check()?;
    let native_mode = base_profile.is_some();
    if native_mode
        && let Some(game) = &session.hosted
        && (!matches!(game.edition, 1..=3) || (game.edition != 1) != game.expansion)
    {
        return Err(invalid_input("native D2R game edition must be 1 (classic), 2 (expansion) or 3 (rotw)"));
    }
    let profile = match (base_profile, realm_proof.is_some()) {
        (Some(p), true) => Some(p.with_realm_proof()),
        (Some(p), false) => Some(p),
        (None, true) => Some(Profile::extended_114d_proof()),
        (None, false) => None,
    };
    let realm_proof = realm_proof.map(|gate| {
        if native_mode {
            if let Some(hosted) = &session.hosted {
                Arc::new(gate.with_require_rotw_dlc(hosted.edition == d2_save::d2r::game_version::WARLOCK))
            } else {
                gate
            }
        } else {
            Arc::new(gate.with_require_rotw_dlc(false))
        }
    });
    let forced_seed = session
        .game_seed
        .unwrap_or(crate::seed::streams::FORCED_SEED_SENTINEL);
    // A game the host creates has its world built for its own settings; a game a client
    // creates has it built for the preloaded settings, and rebuilt at the 0x67 for others.
    let prebuilt = prebuilt_settings(&session);
    let allow_prepared = session.game_seed.is_none();

    thread::scope(|scope| {
        let (published, _prebuilding) = sync_channel::<()>(1);
        let (create, created) = sync_channel::<LiveGameSettings>(1);
        let (built, building) = sync_channel::<io::Result<LiveWorld>>(1);
        thread::Builder::new()
            .name("d2-tcpip-world".into())
            .spawn_scoped(scope, move || {
                let preloaded = match loading.wait() {
                    Ok(preloaded) => preloaded,
                    Err(error) => {
                        let _ = built.send(Err(error));
                        return;
                    }
                };
                let prepared = prepare()
                    .filter(|world| allow_prepared && world.settings == prebuilt)
                    .map(|world| world.world);
                build_world_for(
                    preloaded.live.clone(),
                    preloaded.native_base_live.clone(),
                    &preloaded.data_root,
                    forced_seed,
                    prebuilt,
                    prepared,
                    true,
                    published,
                    created,
                    built,
                );
            })?;
        let mut application = TcpIpApplication {
            preloaded: loading,
            profile,
            realm_proof,
            events,
            seats: Vec::new(),
            game: None,
            create: Some(create),
            live: LiveRealm::new(building),
            next_unit_id: Arc::new(AtomicU32::new(1)),
            game_frame: 0,
            departed_player: false,
            catalogue: Arc::new(Mutex::new(None)),
        };
        if let Some(hosted) = session.hosted {
            let flags = hosted_flags(&hosted);
            let edition = if matches!(hosted.edition, 1..=3) {
                hosted.edition
            } else {
                LiveGameSettings::default_edition(hosted.expansion)
            };
            let zones = if native_mode && hosted.expansion && hosted.terror_zones {
                ZoneChoice::AwaitingLogin(hosted.terror_creator)
            } else {
                ZoneChoice::Off
            };
            application.create_game(hosted.name, hosted.difficulty, flags, edition, None, zones)?;
        }
        ready(&listener)?;
        let identities = &SEAT_IDENTITIES[..session.seats];
        let result = match clock {
            Some(clock) => multi_peer::run_open_with_clock(
                listener,
                Compression::Huffman,
                identities,
                &mut application,
                stop,
                clock,
            ),
            None => multi_peer::run_open(
                listener,
                Compression::Huffman,
                identities,
                &mut application,
                stop,
            ),
        };
        // A game that never started releases the waiting builder.
        application.create = None;
        result?;
        Ok(match application.game.as_ref() {
            _ if stop.is_requested() => SessionEnd::Stopped,
            Some(OpenGame { creator: Some(_), .. }) => SessionEnd::CreatorLeft,
            Some(OpenGame { creator: None, .. }) => SessionEnd::LastPlayerLeft,
            None => SessionEnd::Stopped,
        })
    })
}

/// The arena flags of a game the host creates: the client-update game of the given mode.
fn hosted_flags(hosted: &HostedGame) -> u32 {
    ARENA_CLIENT_UPDATE
        | (u32::from(hosted.difficulty) << 12)
        | if hosted.hardcore { ARENA_HARDCORE } else { 0 }
        | if hosted.expansion { ARENA_EXPANSION } else { 0 }
}

impl TcpIpApplication<'_> {
    fn enter(
        &mut self,
        peer: Peer,
        client: crate::egress::frame::Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: multi_peer::QueueLoad<'_>,
    ) -> Result<(), multi_peer::AdmitError> {
        let seat = self.seat(peer)?;
        let unit_id = seat
            .unit_id
            .ok_or_else(|| io::Error::other("live world admitted an unloaded character"))?;
        let admission = seat
            .admission
            .as_ref()
            .and_then(|admission| admission.as_ref().ok())
            .ok_or_else(|| io::Error::other("live world admitted a refused character"))?;
        let player = admission.live_player(unit_id).map_err(multi_peer::AdmitError::Rejected)?;
        let stash = admission.stash().map(|s| s.value.clone());
        let native = self.profile.is_some_and(|p| !p.is_extended_114d_proof());
        let world = self.live.install(&self.next_unit_id)?;
        world.set_open_host(true);
        if native && let Some(game) = &self.game {
            match &game.zones {
                ZoneChoice::Off => world.configure_terror_zones(false, None),
                ZoneChoice::AwaitingLogin(_) => world.configure_terror_zones(true, None),
                ZoneChoice::Creator(id) => world.configure_terror_zones(true, Some(*id)),
            }
        }
        world.admit(peer, client, &player, bootstrap, priming_at, queue_load)?;
        if let Some(stash) = stash {
            world.validate_shared_stash(peer, &stash).map_err(multi_peer::AdmitError::Rejected)?;
        }
        if native {
            let original = world.save_state(peer);
            let admission = self.seat_mut(peer)?.admission.as_mut()
                .and_then(|entry| entry.as_mut().ok()).ok_or_else(unknown_peer)?;
            admission.establish_baseline(original).map_err(multi_peer::AdmitError::Rejected)?;
        }
        Ok(())
    }

    /// Create the open game, publish its 0xB2 row and prepare its world.
    fn create_game(
        &mut self,
        name: Vec<u8>,
        difficulty: u8,
        arena_flags: u32,
        edition: u8,
        creator: Option<(ConnectionId, u8)>,
        zones: ZoneChoice,
    ) -> io::Result<()> {
        let arena_flags = arena_flags & KEPT_ARENA_FLAGS;
        let expansion = arena_flags & ARENA_EXPANSION != 0;
        let ladder = arena_flags & ARENA_LADDER != 0;
        let settings = LiveGameSettings {
            expansion,
            difficulty,
            ladder,
            edition,
        };
        let create = self
            .create
            .take()
            .ok_or_else(|| io::Error::other("the open game was already created"))?;
        create
            .send(settings)
            .map_err(|_| io::Error::other("the live world builder ended"))?;
        let report = GameReport {
            name: name.clone(),
            difficulty,
            expansion,
            hardcore: arena_flags & ARENA_HARDCORE != 0,
            edition,
        };
        let mut game_name = name;
        game_name.resize(GAME_LIST_NAME_BYTES, 0);
        *self.catalogue.lock().map_err(|_| poisoned())? = Some(s2c::GameListEntry {
            game_name,
            client_count: 0,
            game_id: FIRST_SERVER_TOKEN,
        });
        self.game = Some(OpenGame {
            flags: s2c::GameFlags {
                difficulty,
                arena_flags,
                expansion: u8::from(expansion),
                ladder: u8::from(ladder),
            },
            expansion,
            hardcore: arena_flags & ARENA_HARDCORE != 0,
            edition,
            creator: creator.map(|(connection, _)| connection),
            zones,
            open_battle_net: creator.is_some_and(|(_, kind)| kind == OPEN_BATTLE_NET_HOST),
        });
        self.events.game_created(&report);
        Ok(())
    }

    fn publish_count(&self) -> io::Result<()> {
        if let Some(entry) = self.catalogue.lock().map_err(|_| poisoned())?.as_mut() {
            entry.client_count = self.seats.len() as u16;
        }
        Ok(())
    }

    fn seat(&self, peer: Peer) -> io::Result<&Seat> {
        self.seats
            .iter()
            .find(|seat| seat.peer == peer)
            .ok_or_else(unknown_peer)
    }

    fn seat_mut(&mut self, peer: Peer) -> io::Result<&mut Seat> {
        self.seats
            .iter_mut()
            .find(|seat| seat.peer == peer)
            .ok_or_else(unknown_peer)
    }

    fn name_taken(&self, name: &[u8]) -> bool {
        self.seats
            .iter()
            .any(|seat| seat.name.eq_ignore_ascii_case(name))
    }

    fn is_native(&self) -> bool {
        self.profile.is_some_and(|p| !p.is_extended_114d_proof())
    }

    /// Validate the create request before seating the creator. Invalid requests close silently.
    fn create_from(
        &mut self,
        connection: ConnectionId,
        request: &c2s::NewGame,
        available: &[PeerIdentity],
        login: Option<&crate::realm_proof::VerifiedLogin>,
    ) -> io::Result<OpenClaim> {
        let Some(name) = terminated(&request.client_name) else {
            return Ok(OpenClaim::Closed);
        };
        let expansion = request.game_flags & ARENA_EXPANSION != 0;
        let rotw_allowed = login.is_none_or(crate::realm_proof::VerifiedLogin::has_rotw_dlc);
        let edition = if !expansion {
            d2_save::d2r::game_version::CLASSIC
        } else if rotw_allowed {
            d2_save::d2r::game_version::WARLOCK
        } else {
            d2_save::d2r::game_version::EXPANSION
        };
        if self.is_native()
            && let Some(login) = login
            && !login.allows_native_edition(edition)
        {
            return Ok(OpenClaim::Refused(code::VERSION_MISMATCH));
        }
        let accepted = self.game.is_none()
            && request.locale <= LAST_CREATE_LOCALE
            && terminated(&request.game_name).is_some()
            && request.game_flags & (ARENA_CLIENT_UPDATE | ARENA_ARENA_LEVEL) != 0
            && !self.name_taken(name)
            && request.class_id < self.class_count_for(edition)
            && matches!(request.game_type, OPEN_BATTLE_NET_HOST | LAN_HOST);
        let difficulty = u8::try_from(request.difficulty)
            .ok()
            .filter(|&difficulty| difficulty <= HIGHEST_DIFFICULTY);
        let (Some(&identity), Some(difficulty)) =
            (available.first().filter(|_| accepted), difficulty)
        else {
            return Ok(OpenClaim::Closed);
        };
        let hardcore = request.game_flags & ARENA_HARDCORE != 0;
        let Ok(ticket) = self.ticket_for(name, hardcore) else {
            return Ok(OpenClaim::Closed);
        };
        let game_name = terminated(&request.game_name).unwrap_or_default().to_vec();
        // Classic peers can send arbitrary values in both unused settings bytes.
        let zones = if self.is_native() {
            match request.d2r_terror_zones() {
                Ok(true) if expansion => ZoneChoice::Creator(connection),
                Ok(_) => ZoneChoice::Off,
                Err(_) => return Ok(OpenClaim::Closed),
            }
        } else {
            ZoneChoice::Off
        };
        self.create_game(game_name, difficulty, request.game_flags, edition, Some((connection, request.game_type)), zones)?;
        self.seat_client(connection, identity, name, request.class_id)?;
        Ok(OpenClaim::Accepted(AuthorizedPeer { identity, ticket }))
    }

    /// Game, version, capacity and name checks can return a 0xB4 refusal.
    /// Later failures, including invalid locale or class, close the connection silently.
    fn join_from(
        &mut self,
        connection: ConnectionId,
        request: &c2s::JoinGame,
        available: &[PeerIdentity],
        login: Option<&crate::realm_proof::VerifiedLogin>,
    ) -> io::Result<OpenClaim> {
        if request.game_id != OPEN_GAME_ID || self.game.is_none() {
            return Ok(OpenClaim::Refused(code::ILLEGAL_JOIN));
        }
        if request.version != CLIENT_VERSION {
            return Ok(OpenClaim::Refused(code::VERSION_MISMATCH));
        }
        if self.is_native()
            && let Some(login) = login
            && self.game.as_ref().is_some_and(|game| !login.allows_native_edition(game.edition))
        {
            return Ok(OpenClaim::Refused(code::VERSION_MISMATCH));
        }
        let Some(&identity) = available.first() else {
            return Ok(OpenClaim::Refused(code::GAME_FULL));
        };
        let name = terminated(&request.client_name).filter(|name| self.is_native() || name.len() >= 2);
        let Some(name) = name.filter(|name| !self.name_taken(name)) else {
            return Ok(OpenClaim::Refused(code::ILLEGAL_JOIN));
        };
        if request.locale >= JOIN_LOCALES
            || request.class_id >= self.class_count()
            || (!self.is_native() && !legal_player_name(&request.client_name))
        {
            return Ok(OpenClaim::Closed);
        }
        let hardcore = self.game.as_ref().is_some_and(|game| game.hardcore);
        let Ok(ticket) = self.ticket_for(name, hardcore) else {
            return Ok(OpenClaim::Closed);
        };
        self.seat_client(connection, identity, name, request.class_id)?;
        Ok(OpenClaim::Accepted(AuthorizedPeer { identity, ticket }))
    }

    fn class_count(&self) -> u8 {
        let edition = self.game.as_ref().map_or(PRELOADED_EDITION, |game| game.edition);
        self.class_count_for(edition)
    }

    fn class_count_for(&self, edition: u8) -> u8 {
        if self.is_native() {
            match edition {
                1 => 5,
                2 => 7,
                _ => 8,
            }
        } else {
            CLASS_COUNT
        }
    }

    fn ticket_for(&self, name: &[u8], hardcore: bool) -> io::Result<JoinTicket> {
        if self.is_native() {
            let name = std::str::from_utf8(name).map_err(|_| invalid_input("invalid native name"))?;
            Ok(JoinTicket::for_native_open_game(OPEN_GAME_ID, name)?.with_hardcore(hardcore))
        } else {
            ticket_for(name, hardcore)
        }
    }

    fn seat_client(
        &mut self,
        connection: ConnectionId,
        identity: PeerIdentity,
        name: &[u8],
        class_id: u8,
    ) -> io::Result<()> {
        // Bind before the upload. A guest who uploads faster cannot take the choice.
        if let Some(game) = &mut self.game {
            game.zones.claim(connection, name);
        }
        self.seats.push(Seat {
            peer: Peer {
                identity,
                connection,
            },
            name: name.to_vec(),
            transfer: SaveTransfer::default(),
            stash_upload: None,
            admission: None,
            unit_id: None,
            loaded: false,
            class_id,
            departure: None,
            pending_save: None,
            native_save_failed: false,
        });
        self.publish_count()
    }

    fn report(seat: &Seat) -> PlayerReport {
        PlayerReport {
            seat: SEAT_IDENTITIES
                .iter()
                .position(|identity| *identity == seat.peer.identity)
                .map_or(u16::MAX, |index| index as u16),
            name: seat.name.clone(),
            class_id: seat.class_id,
        }
    }

    /// The save armed for `peer` was sent in full.
    fn save_sent(&mut self, peer: Peer) {
        let events = self.events;
        if let Ok(seat) = self.seat_mut(peer)
            && let Some((reason, bytes)) = seat.pending_save.take()
        {
            events.save_sent(&seat.name, bytes, reason);
        }
    }

    /// Load the bytes uploaded so far once per client.
    fn admit_upload(&mut self, peer: Peer) -> io::Result<()> {
        let Some(preloaded) = self.preloaded.poll().transpose()? else {
            return Ok(());
        };
        let tables = &preloaded.tables;
        let game = self.game.as_ref().ok_or_else(no_game)?;
        let (expansion, hardcore, difficulty, ladder, edition) = (
            game.expansion,
            game.hardcore,
            game.flags.difficulty,
            game.flags.ladder != 0,
            game.edition,
        );
        let shared = self.profile.is_some_and(Profile::shared_stash);
        let seat = self.seat_mut(peer)?;
        if seat.admission.is_some() {
            return Ok(());
        }
        let name = String::from_utf8_lossy(&seat.name).into_owned();
        let spec = UploadGameSpec {
            char_name: &name,
            expansion,
            hardcore,
            difficulty,
            ladder,
            is_bnet: false,
        };
        seat.admission = Some(
            match seat.transfer.accumulated().filter(|save| !save.is_empty()) {
                Some(save) => tables.admit(save, &spec, seat.class_id, edition)?,
                None => Err(NO_NETWORK_SAVE),
            },
        );
        if shared && let Some(Ok(hero)) = &mut seat.admission {
            let attached = seat.stash_upload.take().is_some_and(|bytes| hero.attach_stash(bytes, None).is_ok());
            if !attached {
                seat.admission = Some(Err(code::BAD_CHARACTER));
            }
        }
        Ok(())
    }

    /// Snapshot the player's live state into the buffer for the next 0xB3 transfer.
    fn save_to_buffer(&mut self, peer: Peer, reason: SaveReason) -> io::Result<()> {
        self.buffer_snapshot(peer, reason, None)
    }

    fn buffer_snapshot(
        &mut self,
        peer: Peer,
        reason: SaveReason,
        snapshot: Option<LiveSave>,
    ) -> io::Result<()> {
        let index = self
            .seats
            .iter()
            .position(|seat| seat.peer == peer)
            .ok_or_else(unknown_peer)?;
        let seat = &mut self.seats[index];
        if !seat.loaded || seat.native_save_failed {
            return Ok(());
        }
        if self.profile.is_some_and(Profile::shared_stash) {
            let hero = seat.admission.as_mut().and_then(|a| a.as_mut().ok()).ok_or_else(unknown_peer)?;
            hero.stash_mut()?.checkpoint();
            return Ok(());
        }
        let native = self.profile.is_some_and(|p| !p.is_extended_114d_proof());
        let snapshot = snapshot.or_else(|| self.live.installed().map(|world| world.save_state(peer)));
        let encoded = match seat.admission.as_mut() {
            Some(Ok(admission)) => admission.network_save(snapshot),
            _ => Ok(None),
        };
        seat.arm_save(native, reason, encoded)
    }

    /// A debug command for the loaded player named `name`, after the frame's client input.
    fn debug_command(&mut self, name: &str, command: &DebugCommand) -> Result<DebugReply, String> {
        let peer = self
            .seats
            .iter()
            .find(|seat| seat.loaded && seat.name.eq_ignore_ascii_case(name.as_bytes()))
            .map(|seat| seat.peer)
            .ok_or_else(|| format!("no player {name} in the game"))?;
        let world = self.live.installed().ok_or("the world is not running")?;
        world.debug_command(peer, command)
    }

    /// Buffer a save for every loaded player.
    fn save_all_players(&mut self, reason: SaveReason) -> io::Result<()> {
        for peer in self.loaded_players() {
            self.save_to_buffer(peer, reason)?;
        }
        Ok(())
    }

    fn loaded_players(&self) -> Vec<Peer> {
        self.seats
            .iter()
            .filter(|seat| seat.loaded && !(self.is_native() && seat.departure.is_some()))
            .map(|seat| seat.peer)
            .collect()
    }

    /// Drain all pending 0xB3 parts in transmission order.
    fn drain(&mut self, peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        if self.native_save_failed(peer) {
            return Err(io::Error::other("native save unavailable"));
        }
        let mut parts = Vec::new();
        self.seat_mut(peer)?.transfer.drain(|part| {
            parts.push(part.clone());
            true
        });
        if !self.is_native() && !parts.is_empty() {
            self.save_sent(peer);
        }
        Ok(parts)
    }

    fn admission(&self, peer: Peer) -> Option<&Admission> {
        self.seat(peer).ok()?.admission.as_ref()?.as_ref().ok()
    }
}

impl MultiPeerApplication for TcpIpApplication<'_> {
    fn realm_catalogue(&self) -> Option<Arc<RealmCatalogue>> {
        let catalogue = Arc::clone(&self.catalogue);
        Some(Arc::new(move || {
            let row = catalogue.lock().ok().and_then(|row| row.clone());
            [row, None]
        }))
    }

    fn claim_open(
        &mut self,
        connection: ConnectionId,
        logon: &OpenLogon,
        available: &[PeerIdentity],
    ) -> io::Result<OpenClaim> {
        self.claim_open_verified(connection, logon, available, None)
    }

    fn claim_open_verified(
        &mut self,
        connection: ConnectionId,
        logon: &OpenLogon,
        available: &[PeerIdentity],
        login: Option<&crate::realm_proof::VerifiedLogin>,
    ) -> io::Result<OpenClaim> {
        match logon {
            OpenLogon::Create(request) => self.create_from(connection, request, available, login),
            OpenLogon::Join(request) => self.join_from(connection, request, available, login),
        }
    }

    fn open_d2r_profile(&self) -> Option<Profile> {
        self.profile
    }

    fn open_realm_proof(&self) -> Option<Arc<crate::realm_proof::RealmProofGate>> {
        self.realm_proof.clone()
    }

    fn native_save_failed(&self, peer: Peer) -> bool {
        self.is_native() && self.seat(peer).is_ok_and(|seat| seat.native_save_failed)
    }

    fn native_save_queued(&mut self, peer: Peer, delivery: multi_peer::NativeSaveDelivery) {
        match delivery {
            multi_peer::NativeSaveDelivery::Buffered => {
                if self.seat(peer).is_ok_and(|seat| !seat.transfer.has_save_data()) {
                    self.save_sent(peer);
                }
            }
            multi_peer::NativeSaveDelivery::Quest(bytes) => {
                if let Ok(seat) = self.seat(peer) {
                    self.events.save_sent(&seat.name, bytes, SaveReason::Quest);
                }
            }
        }
    }

    fn receive_stash_upload(&mut self, peer: Peer, snapshot: d2_gs::stash::Snapshot) -> io::Result<()> {
        if !self.profile.is_some_and(Profile::shared_stash)
            || snapshot.generation != 0 || snapshot.final_save
            || snapshot.character.is_empty() || snapshot.character.len() >= D2R_UPLOAD_LIMIT as usize
            || snapshot.stash.is_empty()
        {
            return Err(invalid_input("invalid shared save upload"));
        }
        let seat = self.seat_mut(peer)?;
        if seat.stash_upload.is_some() || seat.admission.is_some() || seat.transfer.accumulated().is_some()
            || !matches!(seat.transfer.accumulate(&snapshot.character, snapshot.character.len() as u32, 0), Ok(true))
        {
            return Err(invalid_input("duplicate or malformed shared save upload"));
        }
        seat.stash_upload = Some(snapshot.stash);
        Ok(())
    }

    fn difficulty_scaling_request(&mut self, _peer: Peer, custom: Option<u8>) -> io::Result<()> {
        if let Some(world) = self.live.installed() {
            world.set_difficulty_scaling(custom, true);
        }
        Ok(())
    }

    fn mod_message_request(
        &mut self,
        peer: Peer,
        channel_id: u16,
        payload: Vec<u8>,
    ) -> io::Result<()> {
        if let Some(world) = self.live.installed() {
            world.handle_mod_message(peer, channel_id, &payload);
        }
        Ok(())
    }

    fn take_mod_messages(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.live
            .installed()
            .map_or_else(Vec::new, |world| world.take_mod_messages(peer))
    }

    fn take_injected_packets(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.live
            .installed()
            .map_or_else(Vec::new, |world| world.take_injected_packets(peer))
    }

    fn peer_unit_id(&self, peer: Peer) -> u32 {
        self.live
            .installed_ref()
            .map_or(u32::from(peer.identity.0), |world| world.peer_unit_id(peer))
    }

    fn stash_request(&mut self, peer: Peer, request: d2_gs::stash::Request) -> io::Result<()> {
        let seat = self.seats.iter_mut().find(|s| s.peer == peer && s.loaded && !s.native_save_failed)
            .ok_or_else(unknown_peer)?;
        let world = self.live.installed().ok_or_else(no_game)?;
        let hero = seat.admission.as_mut().and_then(|a| a.as_mut().ok()).ok_or_else(unknown_peer)?;
        hero.apply_stash(world, peer, request)?;
        Ok(())
    }

    fn stash_output(&mut self, peer: Peer, final_save: bool) -> io::Result<Vec<Vec<u8>>> {
        if final_save {
            // A departing guest can change the state of the survivors as well.
            // Their next checkpoint must be rebuilt from the live game.
            for seat in &mut self.seats {
                if seat.peer != peer && seat.loaded && seat.departure.is_none() && !seat.native_save_failed
                    && let Some(Ok(hero)) = &mut seat.admission
                {
                    hero.stash_mut()?.checkpoint();
                }
            }
        }
        let seat = self.seats.iter_mut().find(|s| s.peer == peer && s.loaded && !s.native_save_failed)
            .ok_or_else(unknown_peer)?;
        let hero = seat.admission.as_mut().and_then(|a| a.as_mut().ok()).ok_or_else(unknown_peer)?;
        let character = if hero.stash_mut()?.needs_snapshot(final_save) {
            let world = self.live.installed().ok_or_else(no_game)?;
            hero.network_save(Some(world.save_state(peer)))?.ok_or_else(|| io::Error::other("missing native character"))?
        } else {
            Vec::new()
        };
        hero.stash_mut()?.output(final_save, character)
    }

    fn receive_d2r_upload(&mut self, peer: Peer, save: &[u8]) -> io::Result<bool> {
        if !self.is_native() || self.profile.is_some_and(Profile::shared_stash) || save.is_empty() || save.len() >= D2R_UPLOAD_LIMIT as usize {
            return Ok(false);
        }
        let transfer = &mut self.seat_mut(peer)?.transfer;
        Ok(transfer.accumulated().is_none()
            && matches!(transfer.accumulate(save, save.len() as u32, 0), Ok(true)))
    }

    fn receive_save_upload(&mut self, peer: Peer, upload: &c2s::SaveUpload) -> io::Result<bool> {
        if self.is_native() {
            return Ok(false);
        }
        let seat = self.seat_mut(peer)?;
        Ok(receive_uploaded_save(&mut seat.transfer, upload).is_ok())
    }

    fn flush_save_part(
        &mut self,
        peer: Peer,
        send: &mut dyn FnMut(&s2c::SavePart) -> bool,
    ) -> bool {
        let Ok(seat) = self.seat_mut(peer) else {
            return false;
        };
        if seat.native_save_failed {
            return true;
        }
        match seat.transfer.send_save_part(|part| send(part)) {
            crate::save_transfer::SavePartStep::Disconnect => true,
            crate::save_transfer::SavePartStep::Sent { last: true } => {
                if !self.is_native() {
                    self.save_sent(peer);
                }
                false
            }
            _ => false,
        }
    }

    fn leave_save_parts(&mut self, peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        self.save_all_players(SaveReason::Checkpoint)?;
        if let Ok(seat) = self.seat_mut(peer)
            && let Some((reason, _)) = seat.pending_save.as_mut()
        {
            *reason = SaveReason::Leave;
        }
        self.drain(peer)
    }

    fn take_save_file_drains(&mut self) -> io::Result<Vec<(Peer, Vec<s2c::SavePart>)>> {
        let mut drains = Vec::new();
        while let Some(saves) = self.live.installed().and_then(LiveWorld::take_save_file_request) {
            for (peer, save) in saves {
                if self.seat(peer).is_ok_and(|seat| seat.loaded && !seat.native_save_failed) {
                    self.buffer_snapshot(peer, SaveReason::Quest, Some(save))?;
                    if !self.profile.is_some_and(Profile::shared_stash) && !self.native_save_failed(peer) {
                        drains.push((peer, self.drain(peer)?));
                        if self.is_native() {
                            self.seat_mut(peer)?.pending_save = None;
                        }
                    }
                }
            }
        }
        // A later request in this frame may have invalidated the same connection.
        drains.retain(|(peer, _)| !self.native_save_failed(*peer));
        Ok(drains)
    }

    fn departure_ends_game(&self, peer: Peer) -> bool {
        match self.game.as_ref().and_then(|game| game.creator) {
            Some(creator) => creator == peer.connection,
            None => self.departed_player && self.seats.iter().all(|seat| seat.unit_id.is_none()),
        }
    }

    fn shutdown_save_parts(&mut self, peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        let seat = self.seat_mut(peer)?;
        if !seat.native_save_failed {
            seat.departure = Some(LeaveCause::Ended);
        }
        self.save_to_buffer(peer, SaveReason::End)?;
        self.drain(peer)
    }

    /// The host has no hosting client: its stop is the exit that ends the game for everyone.
    fn stop_ends_open_game(&self) -> bool {
        true
    }

    fn retire(&mut self, peer: Peer) -> io::Result<()> {
        let index = self
            .seats
            .iter()
            .position(|seat| seat.peer == peer)
            .ok_or_else(unknown_peer)?;
        let seat = self.seats.remove(index);
        // A native encoding failure is local even if the affected seat created the game.
        // Existing players continue under the host's last-player rule.
        if seat.native_save_failed
            && let Some(game) = &mut self.game
            && game.creator == Some(peer.connection)
        {
            game.creator = None;
            // Zone eligibility stays tied to the original character.
        }
        // `save` already cleared `loaded`; a unit id marks a client whose character loaded.
        if seat.unit_id.is_some() {
            self.departed_player = true;
            let cause = seat.departure.unwrap_or(LeaveCause::Dropped);
            self.events.player_left(&Self::report(&seat), cause);
        }
        self.publish_count()
    }

    fn game_flags(&self, _peer: Peer) -> s2c::GameFlags {
        self.game
            .as_ref()
            .map(|game| game.flags.clone())
            .expect("an admitted client has a game")
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.admit_upload(peer)?;
        let next_unit_id = Arc::clone(&self.next_unit_id);
        let events = self.events;
        let seat = self.seat_mut(peer)?;
        let admission = match seat.admission.as_mut().ok_or_else(unknown_peer)? {
            Ok(admission) => admission,
            Err(error_code) => {
                return Ok(ApplicationLoad::Refused(s2c::SystemError {
                    error_code: *error_code,
                }));
            }
        };
        let unit_id = NonZeroU32::new(next_unit_id.fetch_add(1, Ordering::Relaxed))
            .ok_or_else(|| io::Error::other("player unit IDs exhausted"))?;
        let load = admission.load_for_peer(unit_id)?;
        if !matches!(load, ApplicationLoad::Refused(_)) {
            if matches!(admission, Admission::Classic(_)) {
                seat.transfer.delete_current();
            }
            seat.unit_id = Some(unit_id);
            seat.loaded = true;
            events.player_joined(&Self::report(seat));
        }
        Ok(load)
    }

    fn game_frame(&mut self, game_frame: u32) {
        self.game_frame = game_frame;
        self.live.note_frame(game_frame);
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.admission(peer)
            .is_some_and(|admission| admission.queue_active_pongs())
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        true
    }

    fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        for input in inputs {
            if let Some(Ok(admission)) = self.seat_mut(input.peer)?.admission.as_mut() {
                admission.apply_command(&input.message);
            }
            if let Some(world) = self.live.installed() {
                world.apply(input.peer, &input.frame);
            }
        }
        let events = self.events;
        events.debug_commands(&mut |name, command| self.debug_command(name, command));
        #[cfg(test)]
        if let Some(world) = self.live.installed() {
            events.stage_frame(world);
        }
        Ok(Vec::new())
    }

    /// Buffer saves for the remaining players. The disconnected player
    /// can no longer receive a save.
    fn save(&mut self, peer: Peer) -> io::Result<()> {
        if let Some(world) = self.live.installed() {
            let save = world.save_state(peer);
            world.forget(peer);
            if let Some(Ok(Admission::Classic(admission))) = self.seat_mut(peer)?.admission.as_mut() {
                admission.set_live_save(save);
            }
        }
        if let Ok(seat) = self.seat_mut(peer) {
            seat.loaded = false;
        }
        self.save_all_players(SaveReason::Checkpoint)
    }

    fn egress_client(
        &mut self,
        peer: Peer,
    ) -> Option<(crate::egress::frame::Client, Option<usize>)> {
        let seat = self.seat(peer).ok()?;
        let unit_id = seat.unit_id?;
        let admission = seat.admission.as_ref()?.as_ref().ok()?;
        let player = admission
            .live_player(unit_id)
            .inspect_err(|error| eprintln!("live world: character unavailable: {error}"))
            .ok()?;
        Some((player.client, admission.load_priming_at()))
    }

    fn owns_egress_game(&self) -> bool {
        true
    }

    fn join_act_pending(&mut self, peer: Peer) -> io::Result<bool> {
        if self.preloaded.poll().transpose()?.is_none() {
            return Ok(true);
        }
        self.admit_upload(peer)?;
        let Some(admission) = self.admission(peer) else {
            return Ok(false);
        };
        let saved_act = admission.saved_act();
        let refused = admission.load_will_be_refused();
        if !self.live.ready()? {
            return Ok(true);
        }
        if let Some(world) = self.live.world_mut() {
            world.set_open_host(true);
        }
        let needs_build = self
            .live
            .world_mut()
            .is_some_and(|world| !world.act_resident_or_building(saved_act));
        if needs_build && refused {
            return Ok(false);
        }
        Ok(self
            .live
            .world_mut()
            .is_some_and(|world| !world.join_act_ready(saved_act)))
    }

    fn live_admit(
        &mut self,
        peer: Peer,
        client: crate::egress::frame::Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
<<<<<<< HEAD
        queue_load: &dyn Fn(
            &mut crate::egress::frame::Client,
            &[ServerMessage],
            Option<usize>,
        ) -> io::Result<()>,
    ) -> io::Result<()> {
        let seat = self.seat(peer)?;
        let unit_id = seat
            .unit_id
            .ok_or_else(|| io::Error::other("live world admitted an unloaded character"))?;
        let admission = seat
            .admission
            .as_ref()
            .and_then(|admission| admission.as_ref().ok())
            .ok_or_else(|| io::Error::other("live world admitted a refused character"))?;
        let player = admission.live_player(unit_id)?;
        let stash = admission.stash().map(|s| s.value.clone());
        let native = self.profile.is_some_and(|p| !p.is_extended_114d_proof());
        let world = self.live.install(&self.next_unit_id)?;
        world.set_open_host(true);
        if self.events.dev_chat_commands() {
            world.set_dev_chat_enabled(true);
        }
        if native && let Some(game) = &self.game {
            match &game.zones {
                ZoneChoice::Off => world.configure_terror_zones(false, None),
                ZoneChoice::AwaitingLogin(_) => world.configure_terror_zones(true, None),
                ZoneChoice::Creator(id) => world.configure_terror_zones(true, Some(*id)),
=======
        queue_load: multi_peer::QueueLoad<'_>,
    ) -> Result<(), multi_peer::AdmitError> {
        let entered = self.enter(peer, client, bootstrap, priming_at, queue_load);
        if let Err(multi_peer::AdmitError::Rejected(error)) = &entered {
            self.seat_mut(peer)?.fail_native_save(error);
            if let Some(world) = self.live.installed() {
                world.turn_away(peer);
>>>>>>> 1b85731 (End only the joiner's session when their save cannot enter the world)
            }
        }
        entered
    }

    fn live_remove(&mut self, peer: Peer, departure: multi_peer::LiveDeparture) {
        if let Ok(seat) = self.seat_mut(peer)
            && seat.departure.is_none()
        {
            seat.departure = Some(match departure {
                multi_peer::LiveDeparture::Left => LeaveCause::Left,
                multi_peer::LiveDeparture::Quest => LeaveCause::Ended,
                multi_peer::LiveDeparture::Dropped => LeaveCause::Dropped,
                multi_peer::LiveDeparture::Disconnected(multi_peer::DISCONNECT_TIMED_OUT) => {
                    LeaveCause::TimedOut
                }
                multi_peer::LiveDeparture::Disconnected(_) => LeaveCause::Disconnected,
            });
        }
        if let Some(world) = self.live.installed() {
            world.depart(peer, departure);
        }
    }

    fn take_quest_leave(&mut self) -> Option<Peer> {
        let creator = self.game.as_ref().filter(|game| game.open_battle_net).and_then(|game| game.creator);
        self.live.installed()?.take_quest_leave(creator)
    }

    fn take_disconnect_requests(&mut self) -> Vec<(Peer, u8)> {
        self.live
            .installed()
            .map(LiveWorld::take_disconnect_requests)
            .unwrap_or_default()
    }

    fn live_queue(&mut self, peer: Peer, messages: &[ServerMessage]) {
        if let Some(world) = self.live.installed() {
            world.queue(peer, messages);
        }
    }

    fn live_pong_pending(&self, peer: Peer) -> bool {
        self.live.pong_pending(peer)
    }

    fn live_frame(
        &mut self,
        game_frame: u32,
        room_output: BTreeMap<Peer, Vec<ServerMessage>>,
    ) -> io::Result<Vec<Peer>> {
        let Some(world) = self.live.installed() else {
            return Ok(Vec::new());
        };
        let entered = world.frame(game_frame, room_output)?;
        let deaths = world.take_death_saves();
        // Save the player's state after death.
        for peer in deaths {
            self.save_to_buffer(peer, SaveReason::Death)?;
        }
        Ok(entered)
    }

    fn live_flush(
        &mut self,
        peer: Peer,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> crate::egress::flush::FlushOutcome {
        let Some(seat) = self.seats.iter_mut().find(|seat| seat.peer == peer) else {
            return Default::default();
        };
        self.live
            .installed()
            .map(|world| world.flush_open(peer, &mut seat.transfer, send_status_updates, send))
            .unwrap_or_default()
    }

    fn checkpoint_due(&self, _frame: u32) -> bool {
        let interval = if self.profile.is_some_and(Profile::shared_stash) {
            crate::shared_stash::INTERVAL
        } else {
            PERIODIC_SAVE_FRAMES
        };
        self.game_frame.is_multiple_of(interval)
    }

    fn save_periodic(&mut self, _frame: u32, peers: &[Peer]) -> io::Result<()> {
        for &peer in peers {
            self.save_to_buffer(peer, SaveReason::Periodic)?;
        }
        Ok(())
    }
}

/// The name in a fixed field when a NUL ends it within the field.
fn terminated(field: &[u8]) -> Option<&[u8]> {
    let field = &field[..field.len().min(NAME_FIELD)];
    let end = field.iter().position(|&byte| byte == 0)?;
    Some(&field[..end])
}

/// Require a NUL-terminated name of letters with at most one interior
/// separator (`'`, `-` or `_`).
fn legal_player_name(field: &[u8]) -> bool {
    let mut separator = false;
    for (index, &byte) in field.iter().take(NAME_FIELD).enumerate() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' => {}
            b'\'' | b'-' | b'_' => {
                let last = field.get(index + 1).is_none_or(|&next| next == 0);
                if separator || index == 0 || last {
                    return false;
                }
                separator = true;
            }
            0 => return index != 0,
            _ => return false,
        }
    }
    false
}

fn ticket_for(name: &[u8], hardcore: bool) -> io::Result<JoinTicket> {
    let name = std::str::from_utf8(name)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    Ok(JoinTicket::new(0, OPEN_GAME_ID, name)?.with_hardcore(hardcore))
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn unknown_peer() -> io::Error {
    io::Error::other("open game peer has no seat")
}

fn no_game() -> io::Error {
    io::Error::other("open game peer joined no game")
}

fn poisoned() -> io::Error {
    io::Error::other("open game catalogue lock poisoned")
}

#[cfg(test)]
mod leave_queue_tests;

#[cfg(test)]
mod worldstone_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Saves(std::cell::RefCell<Vec<(Vec<u8>, usize, SaveReason)>>);

    impl SessionEvents for Saves {
        fn save_sent(&self, name: &[u8], bytes: usize, reason: SaveReason) {
            self.0.borrow_mut().push((name.to_vec(), bytes, reason));
        }
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn successful_load_releases_the_upload_before_the_first_checkpoint() {
        use d2_save::save_sections::CharStat;

        let root = DataRoot::legacy(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
        let data = Arc::new(Preloaded::load(&root).unwrap());
        let stat = |id, value| CharStat { id, param: 0, value };
        let stats = [stat(6, 50 << 8), stat(7, 50 << 8), stat(12, 1)];
        let save = data
            .tables
            .classic()
            .empty_save_with_stats("Alpha", 0, true, &stats)
            .unwrap();
        let loading = Loading::loaded(data);
        let saves = Saves::default();
        let mut app = TcpIpApplication {
            preloaded: &loading,
            profile: None,
            realm_proof: None,
            events: &saves,
            seats: Vec::new(),
            game: Some(OpenGame {
                flags: s2c::GameFlags::default(),
                expansion: true,
                hardcore: false,
                edition: 3,
                creator: None,
                zones: ZoneChoice::Off,
                open_battle_net: false,
            }),
            create: None,
            live: LiveRealm::new(sync_channel(1).1),
            next_unit_id: Arc::new(AtomicU32::new(1)),
            game_frame: 0,
            departed_player: false,
            catalogue: Arc::default(),
        };
        app.seat_client(ConnectionId(1), SEAT_IDENTITIES[0], b"Alpha", 0)
            .unwrap();
        let peer = app.seats[0].peer;
        for part in crate::save_transfer::upload_parts(&save) {
            assert!(app.receive_save_upload(peer, &part).unwrap());
        }
        assert_eq!(app.seats[0].transfer.accumulated(), Some(save.as_slice()));
        assert!(!matches!(app.load(peer).unwrap(), ApplicationLoad::Refused(_)));
        assert!(app.seats[0].transfer.completed());
        assert!(app.seats[0].transfer.accumulated().is_none());

        app.save_to_buffer(peer, SaveReason::Checkpoint).unwrap();
        let image = app.seats[0].transfer.accumulated().unwrap();
        let header = d2_save::save_header::SaveHeader::parse(image).unwrap();
        assert_eq!(header.name, b"Alpha".as_slice());
        let expected = d2_gs::open_game::return_parts(image);
        assert_eq!(app.drain(peer).unwrap(), expected);
    }

    #[test]
    fn native_save_failure_preserves_the_previous_image_and_isolates_the_creator() {
        let invalid = crate::character::native_items::validate(&LiveSave::default()).unwrap_err();
        // A stat without a table width fails inside the retail writer.
        let mut save = d2_save::d2r::D2rSave::default();
        save.head.header.version = d2_gs::d2r::SAVE_VERSION;
        save.stats.stats.push(d2_save::layout::char_stats::CharStat {
            id: 12, param: Some(0), value: Some(1),
        });
        let encoding = save.encode_native(&d2_tables::TxtSaveTables::default()).unwrap_err();
        for replacement in [
            Err(invalid),
            Err(io::Error::new(io::ErrorKind::InvalidData, encoding)),
            Ok(None),
            Ok(Some(Vec::new())),
            Ok(Some(vec![0; D2R_UPLOAD_LIMIT as usize])),
        ] {
            let loading = Loading::default();
            let saves = Saves::default();
            let mut app = TcpIpApplication {
                preloaded: &loading,
                profile: Some(Profile::new(95032, ALL_CAPABILITIES)),
                realm_proof: None,
                events: &saves,
                seats: Vec::new(),
                game: Some(OpenGame {
                    flags: s2c::GameFlags::default(),
                    expansion: true,
                    hardcore: false,
                    edition: 3,
                    creator: Some(ConnectionId(1)),
                    zones: ZoneChoice::Creator(ConnectionId(1)),
                    open_battle_net: false,
                }),
                create: None,
                live: LiveRealm::new(sync_channel(1).1),
                next_unit_id: Arc::new(AtomicU32::new(3)),
                game_frame: 0,
                departed_player: false,
                catalogue: Arc::default(),
            };
            for (index, name) in [b"Alpha", b"Bravo"].into_iter().enumerate() {
                app.seat_client(ConnectionId(index as u64 + 1), SEAT_IDENTITIES[index], name, 0).unwrap();
                let seat = &mut app.seats[index];
                seat.loaded = true;
                seat.unit_id = NonZeroU32::new(index as u32 + 1);
                seat.arm_save(true, SaveReason::Periodic, Ok(Some(vec![index as u8; 300]))).unwrap();
            }
            let (bad, good) = (app.seats[0].peer, app.seats[1].peer);
            assert!(!app.flush_save_part(bad, &mut |part| part.first_part == 1));
            app.native_save_queued(bad, multi_peer::NativeSaveDelivery::Buffered);
            let previous = app.seats[0].transfer.clone();
            app.seats[0].arm_save(true, SaveReason::Death, replacement).unwrap();
            assert!(app.native_save_failed(bad));
            assert!(app.flush_save_part(bad, &mut |_| panic!("stale continuation")));
            assert!(app.shutdown_save_parts(bad).is_err());
            assert_eq!(app.seats[0].transfer, previous);
            assert!(app.seats[0].pending_save.is_none());
            app.retire(bad).unwrap();
            assert!(!app.departure_ends_game(bad));
            assert_eq!(app.drain(good).unwrap(), d2_gs::open_game::return_parts(&[1; 300]));
            assert!(saves.0.borrow().is_empty());
            app.native_save_queued(good, multi_peer::NativeSaveDelivery::Buffered);
            assert_eq!(*saves.0.borrow(), [(b"Bravo".to_vec(), 300, SaveReason::Periodic)]);
            app.retire(good).unwrap();
            assert!(app.departure_ends_game(good));
        }
    }

    fn field(name: &[u8]) -> Vec<u8> {
        let mut field = name.to_vec();
        field.resize(NAME_FIELD, 0);
        field
    }

    #[test]
    fn player_names_follow_the_join_charset() {
        assert!(legal_player_name(&field(b"Ab")));
        assert!(legal_player_name(&field(b"Ab-cd")));
        assert!(!legal_player_name(&field(b"Ab-c_d")));
        assert!(!legal_player_name(&field(b"-Abc")));
        assert!(!legal_player_name(&field(b"Abc-")));
        assert!(!legal_player_name(&field(b"Ab1")));
        assert!(!legal_player_name(&[b'A'; NAME_FIELD]));
        assert_eq!(terminated(&field(b"Name")), Some(&b"Name"[..]));
        assert_eq!(terminated(&[b'A'; NAME_FIELD]), None);
    }

    #[test]
    fn hosted_zone_choice_binds_once_before_uploads_finish() {
        let mut named = ZoneChoice::AwaitingLogin(Some(b"Founder".to_vec()));
        let mut first = ZoneChoice::AwaitingLogin(None);
        let mut off = ZoneChoice::Off;
        for (id, name) in [(7, "Guest"), (8, "founder"), (9, "Founder")] {
            for choice in [&mut named, &mut first, &mut off] {
                choice.claim(ConnectionId(id), name.as_bytes());
            }
        }
        assert!(matches!(named, ZoneChoice::Creator(ConnectionId(8))));
        assert!(matches!(first, ZoneChoice::Creator(ConnectionId(7))));
        assert!(matches!(off, ZoneChoice::Off));
    }

    #[test]
    fn hosted_games_keep_their_mode_in_the_arena_flags() {
        let flags = hosted_flags(&HostedGame {
            name: b"Game".to_vec(),
            difficulty: 2,
            expansion: true,
            hardcore: true,
            edition: 3,
            terror_zones: true,
            terror_creator: None,
        });
        assert_eq!(flags & KEPT_ARENA_FLAGS, flags);
        assert_eq!((flags >> 12) & 3, 2);
        assert_ne!(flags & ARENA_HARDCORE, 0);
        assert_ne!(flags & ARENA_EXPANSION, 0);
    }

    #[test]
    #[ignore = "requires a native D2R installation via D2_SERVER_TEST_DATA_D2R_INSTALL"]
    fn native_dual_preload_supports_all_three_editions_and_enforces_admission() {
        let roots = std::env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL")
            .expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
        let root_path = std::env::split_paths(&roots).next().expect("at least one D2R path");
        let rotw_root = DataRoot::native_d2r(&root_path);
        let base_root = rotw_root.for_native_edition(1);

        let started = Instant::now();
        let preloaded = Preloaded::load(&rotw_root).unwrap();
        let preload_ms = started.elapsed().as_millis();
        assert!(preloaded.native_base_live.is_some());

        // Building Act I worlds for all three editions from the dual-preloaded state uses
        // the matching preloaded bank without recompiling tables.
        for (edition, expansion, expected_root) in [
            (1u8, false, &base_root),
            (2u8, true, &base_root),
            (3u8, true, &rotw_root),
        ] {
            let t0 = Instant::now();
            let prepared = preloaded
                .prepare_world(LiveGameSettings {
                    expansion,
                    difficulty: 0,
                    ladder: false,
                    edition,
                })
                .unwrap();
            let ms = t0.elapsed().as_millis();
            eprintln!("native edition {edition} prepared in {ms} ms (dual preload {preload_ms} ms)");
            assert_eq!(prepared.mode(), (0, expansion, edition));
            assert!(prepared.world.built_for(expected_root, expansion, 0));
        }

        // Verify admission matches edition 1/2/3 saves against their own edition and rejects
        // mismatches or invalid classes (Warlock in 1/2, Druid/Assassin in 1).
        let Tables::Native { base: base_tables, .. } = &preloaded.tables else {
            panic!("expected dual native tables");
        };
        let mut rotw_src = rotw_root.open(true).unwrap();
        let rotw_sorc = crate::character::native_starter::create(&mut rotw_src, "Hero", 1, false, false, 1, 1).unwrap();
        let rotw_warlock = crate::character::native_starter::create(&mut rotw_src, "Lock", 7, false, false, 1, 1).unwrap();

        let retag = |bytes: &[u8], edition: u8, tables: &NativeTables| -> Vec<u8> {
            use d2_save::layout::d2r_head::HeaderLadder;
            let mut save = d2_save::d2r::D2rSave::parse_native(bytes, tables.save_tables()).unwrap();
            let HeaderLadder::LadderV104(ladder) = &mut save.head.header.ladder else {
                panic!("expected v105 header ladder");
            };
            ladder.game_version = edition;
            if edition == 1 {
                save.head.header.status &= !0x20;
                save.head.header.merc = Default::default();
                save.items.tail = None;
            } else {
                save.head.header.status |= 0x20;
                if edition != 3 && let Some(tail) = &mut save.items.tail {
                    tail.demon = None;
                }
            }
            save.encode_native(tables.save_tables()).unwrap()
        };
        let classic_sorc = retag(&rotw_sorc, 1, base_tables);
        let lod_sorc = retag(&rotw_sorc, 2, base_tables);
        let rotw_druid = crate::character::native_starter::create(&mut rotw_src, "Drud", 5, false, false, 1, 1).unwrap();
        let lod_druid = retag(&rotw_druid, 2, base_tables);

        let spec = |name: &'static str, expansion: bool| UploadGameSpec {
            char_name: name,
            expansion,
            hardcore: false,
            difficulty: 0,
            ladder: false,
            is_bnet: false,
        };
        // Matching edition succeeds for all 3 editions.
        assert!(preloaded.tables.admit(&classic_sorc, &spec("Hero", false), 1, 1).unwrap().is_ok());
        assert!(preloaded.tables.admit(&lod_sorc, &spec("Hero", true), 1, 2).unwrap().is_ok());
        assert!(preloaded.tables.admit(&lod_druid, &spec("Drud", true), 5, 2).unwrap().is_ok());
        assert!(preloaded.tables.admit(&rotw_sorc, &spec("Hero", true), 1, 3).unwrap().is_ok());
        assert!(preloaded.tables.admit(&rotw_warlock, &spec("Lock", true), 7, 3).unwrap().is_ok());
        // Cross-edition mismatches, RotW items in base editions, and Warlock outside edition 3 are refused.
        assert_eq!(
            preloaded.tables.admit(&lod_sorc, &spec("Hero", true), 1, 3).unwrap().err(),
            Some(code::VERSION_MISMATCH)
        );
        assert_eq!(
            preloaded.tables.admit(&rotw_sorc, &spec("Hero", true), 1, 2).unwrap().err(),
            Some(code::VERSION_MISMATCH)
        );
        assert_eq!(
            preloaded.tables.admit(&classic_sorc, &spec("Hero", true), 1, 2).unwrap().err(),
            Some(code::CLASSIC_IN_EXPANSION)
        );
        assert_eq!(
            preloaded.tables.admit(&lod_sorc, &spec("Hero", false), 1, 1).unwrap().err(),
            Some(code::EXPANSION_IN_CLASSIC)
        );
        assert!(preloaded.tables.admit(&rotw_warlock, &spec("Lock", true), 7, 2).unwrap().is_err());
        assert!(preloaded.tables.admit(&lod_druid, &spec("Drud", false), 5, 1).unwrap().is_err());
        // Verify base and rotw compiled from distinct table banks (cubemain & levels differ).
        let mut base_src = base_root.open(true).unwrap();
        let rotw_cube = rotw_src.read_gameplay(r"data\global\excel\cubemain.bin").unwrap().unwrap().bytes;
        let base_cube = base_src.read_gameplay(r"data\global\excel\cubemain.bin").unwrap().unwrap().bytes;
        let count = |bin: &[u8]| u32::from_le_bytes(bin[..4].try_into().unwrap());
        assert!(count(&rotw_cube) > count(&base_cube), "rotw={} base={}", count(&rotw_cube), count(&base_cube));
        let rotw_levels = rotw_src.read_gameplay(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
        let base_levels = base_src.read_gameplay(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
        assert!(count(&rotw_levels) > count(&base_levels), "rotw={} base={}", count(&rotw_levels), count(&base_levels));
    }
}
