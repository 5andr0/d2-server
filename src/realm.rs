use std::{
    collections::BTreeMap,
    io,
    net::{SocketAddr, SocketAddrV4, TcpListener},
    num::{NonZeroU16, NonZeroU32},
    sync::{
        Arc, Mutex, MutexGuard, TryLockError,
        atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
        mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use crate::{
    data_source::DataRoot,
    host::StopHandle,
    multi_peer::{
        self, AuthorizedPeer, ConnectionId, MAX_REALM_SEATS, MultiPeerApplication, Peer,
        PeerIdentity, PeerInput, PeerReply, RealmClaim,
    },
    session::{
        Application, ApplicationLoad, JoinTicket, RealmCatalogue, RealmFrameWindow,
        RealmSessionClaim, run_realm_once_with_game_clock_and_catalogue,
    },
    tick::FRAME_MILLIS,
    transport::Compression,
};
use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage, c2s::JoinGame, s2c}};
use d2_realm::control::GsRecord;

use crate::{
    admission::{Admission, RealmSaveImage, Tables},
    character::{PreparedCharacterTables, live_world::{LiveData, LiveWorld}, native_load::NativeTables},
};

#[cfg(test)]
use crate::tick::TickGate;

mod catalogue;
mod live_pool;
mod membership;
mod pool;
mod soj;
mod store;
mod wire;

use catalogue::Catalogue;
use membership::{Event, Ledger, Member};
use store::{LoadedCharacter, SaveOutcome, Store};
use wire::{DecodedRequest, Join, Request, RequestKind};

/// The admission probe's game slots.
pub const MAX_GAME_SLOTS: usize = 2;
pub use live_pool::MAX_LIVE_GAME_SLOTS;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
const VOUCH_LIFETIME: Duration = Duration::from_secs(60);
const INITIAL_EMPTY_CREATE_MILLIS: u32 = 300_000;
const CONTROL_POLL: Duration = Duration::from_millis(20);
const REQUESTS_PER_PASS: usize = 8;
const SUCCESS: u32 = 0;
const REFUSED: u32 = 1;
const SERVER_FULL: u32 = 3;
pub(crate) const SEAT_IDENTITIES: [PeerIdentity; MAX_REALM_SEATS] = [
    PeerIdentity(1),
    PeerIdentity(2),
    PeerIdentity(3),
    PeerIdentity(4),
    PeerIdentity(5),
    PeerIdentity(6),
    PeerIdentity(7),
    PeerIdentity(8),
];
// Each unreleased seat may post one attachment, periodic checkpoint, stash save,
// death save, final save, and retirement.
const LIFECYCLE_EVENTS_PER_SEAT: usize = 6;

pub struct Config {
    /// `--data-dir` and `--data`: the installed data every world of this host loads.
    pub data_root: DataRoot,
    pub store_addr: SocketAddr,
    pub listen: SocketAddr,
    pub advertised: Option<SocketAddrV4>,
    pub gsid: u32,
    pub game_id: u16,
    pub game_count: NonZeroU16,
    pub labels: String,
    pub exit_after: Option<Duration>,
    /// Stop orderly once standard input reaches its end (the supervisor closed it).
    pub exit_on_input_end: bool,
    pub seats: usize,
    pub game_slots: usize,
    pub compression: Compression,
    pub write_saves: bool,
    pub public_d2gs_games: BTreeMap<u16, String>,
    /// `--live-world`: each game runs the generated Act I world (`character::live_world`).
    pub live_world: bool,
    /// `--game-seed` fixes the live world's seed. `None` uses the clock.
    pub game_seed: Option<u32>,
    /// Sales per realm walk. Absent keeps the realm's vendor trigger disabled.
    pub soj_threshold: Option<NonZeroU32>,
}

struct Vouch<A> {
    identity: RealmIdentity,
    saved: LoadedSave,
    ticket: JoinTicket,
    application: A,
    expires: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RealmIdentity {
    account: String,
    character: String,
}

#[derive(Clone, PartialEq, Eq)]
struct SaveFence {
    identity: RealmIdentity,
    revision: u64,
}

struct LoadedSave {
    revision: u64,
    baseline: Option<Vec<u8>>,
}

struct ClaimedCharacter<A> {
    ticket: JoinTicket,
    application: A,
    fence: SaveFence,
    baseline: Option<Vec<u8>>,
}

impl RealmIdentity {
    fn member(self, peer: Peer, application: &Admission) -> Member {
        let (class, level) = application.saved_class_and_level();
        Member {
            peer,
            account: self.account,
            character: self.character,
            class: u32::from(class),
            level: u32::from(level),
        }
    }
}

enum Seat<A> {
    Unissued,
    Pending(Vouch<A>),
    Attached {
        fence: SaveFence,
        connection: ConnectionId,
        terminal_save_seen: bool,
    },
    Closed,
}

struct SeatBank<A> {
    slots: [Seat<A>; MAX_REALM_SEATS],
    capacity: usize,
    identity_offset: usize,
    closed: bool,
    initial_frame_window: Arc<InitialFrameWindow>,
}

#[derive(Default)]
struct EmptyGameAge {
    since_tick: u32,
}

#[derive(Default)]
struct InitialFrameWindow(AtomicU8);

#[cfg(test)]
#[derive(Default)]
struct InitialFrameClock {
    gate: TickGate,
    frame: u32,
    last_dispatch: u32,
    vacancy: EmptyGameAge,
}

#[derive(Default)]
struct AnnouncedRealmFrames {
    age: Option<u32>,
    checkpoint: bool,
    last_vacancy_dispatch: u32,
    vacancy: EmptyGameAge,
}

#[derive(Clone, Copy)]
struct OfferSlot {
    index: usize,
    refresh: bool,
}

struct PreparedOffer {
    slot: OfferSlot,
    ticket: JoinTicket,
    application: Admission,
    saved: LoadedSave,
}

struct ControlSeats<'a> {
    bank: &'a Mutex<SeatBank<Admission>>,
    lifecycle: &'a Receiver<Lifecycle>,
    promotion: Option<&'a PromotionGate>,
}

/// The orderly host stop: `--exit-after` and `--exit-on-input-end`.
#[derive(Clone, Copy, Default)]
pub(crate) struct StopAt {
    at: Option<Instant>,
    input_end: Option<&'static AtomicBool>,
}

impl StopAt {
    pub(crate) fn due(self, now: Instant) -> bool {
        self.at.is_some_and(|end| now >= end)
            || self.input_end.is_some_and(|ended| ended.load(Ordering::Acquire))
    }
}

/// Drain standard input on a detached thread and flag its end (or a read error).
fn watch_input_end() -> io::Result<&'static AtomicBool> {
    static ENDED: AtomicBool = AtomicBool::new(false);
    thread::Builder::new()
        .name("d2r-realm-input-end".into())
        .spawn(|| {
            let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
            ENDED.store(true, Ordering::Release);
        })?;
    Ok(&ENDED)
}

#[derive(Default)]
struct PromotionGate(AtomicBool);

impl PromotionGate {
    fn is_sealed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn seal(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Order the start of a successful ACK against closing the game.
    fn begin_ack(&self) -> bool {
        self.0
            .compare_exchange(false, false, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

enum Lifecycle {
    Attached {
        member: Member,
        at: Instant,
        committed: Option<CommittedSave>,
        verified_entitlements: Option<u32>,
    },
    Save(CapturedSave),
    Death(CapturedSave),
    Stash(CapturedSave),
    // Keep the conditional sweep in the departing seat's one terminal event.
    Cleanup(CapturedSave, Vec<CapturedSave>),
    // Only a successful atomic commit sends the receipt. A dropped sender also
    // covers early returns, failed offers and a closed controller.
    Sale(CapturedSave, soj::Contribution, SyncSender<()>),
    SojOccupied(soj::Occupied),
    Retired(Peer),
}

struct CaptureSaves {
    peer: Peer,
    fence: SaveFence,
    checkpoint_pending: Arc<AtomicBool>,
    death_pending: Arc<AtomicBool>,
}

struct CheckpointPermit(Arc<AtomicBool>);

enum SaveKind {
    Stash,
    Terminal,
    Periodic,
    Death,
    Cleanup,
    Sale(soj::Contribution, SyncSender<()>),
}

struct CapturedSave {
    peer: Peer,
    fence: SaveFence,
    image: RealmSaveImage,
    at: SystemTime,
    checkpoint: Option<CheckpointPermit>,
}

struct CommittedSave {
    peer: Peer,
    stash: Option<store::LoadedStash>,
    fence: SaveFence,
    /// The revision and blob of the last confirmed write fence the next store request.
    revision: u64,
    stored: Vec<u8>,
    /// Compare new saves with the last image submitted, even if the write failed.
    cached: Vec<u8>,
    // The normalized hash the realm writer caches per client. It is seeded from the
    // delivered save and set before each database write.
    checksum: u32,
}

enum CommitResult {
    Skipped,
    ImageError(io::Error),
    Stored(u64),
    Stale,
    StoreError(io::Error),
}

impl CommitResult {
    fn delivered(&self) -> bool {
        matches!(self, Self::Stored(_) | Self::Stale | Self::StoreError(_))
    }
}

struct SingleRealmApplication {
    application: Admission,
    lifecycle: SyncSender<Lifecycle>,
    saves: Option<CaptureSaves>,
}

struct SingleRealmFrameWindow<'a> {
    window: &'a InitialFrameWindow,
    last_dispatch: u32,
    vacancy: EmptyGameAge,
}

impl RealmFrameWindow for SingleRealmFrameWindow<'_> {
    fn is_published(&self) -> bool {
        self.window.is_published()
    }

    fn finish_vacancy_frame(&mut self, age: u32, now: u32) {
        self.window
            .dispatch_vacancy(age, now, &mut self.last_dispatch, &mut self.vacancy);
    }
}

struct RealmApplication<'a> {
    bank: &'a Mutex<SeatBank<Admission>>,
    promotion: &'a PromotionGate,
    game_id: u16,
    game_edition: u8,
    catalogue: Option<Arc<Catalogue>>,
    attached: [Option<AttachedCharacter>; MAX_REALM_SEATS],
    /// Player units and their corpses draw GUIDs from the same counter.
    next_unit_id: Arc<AtomicU32>,
    lifecycle: SyncSender<Lifecycle>,
    stop: &'a StopHandle,
    window: &'a InitialFrameWindow,
    frames: AnnouncedRealmFrames,
    live: Option<LiveRealm>,
    soj: Option<soj::Participant>,
}

/// Build the live world off the frame thread. Frames run without a world until
/// the first JoinAct installs it. JoinAct waits while the build is in progress.
pub(crate) struct LiveRealm {
    zones: RealmZones,
    /// Hosted frames elapsed before the first JoinAct installs the world.
    initial_frame: u32,
    /// The builder's result until it arrives.
    building: Option<Receiver<io::Result<LiveWorld>>>,
    /// The built world, waiting for the first JoinAct.
    built: Option<io::Result<LiveWorld>>,
    world: Option<LiveWorld>,
}

/// Expansion mode, difficulty, ladder status and native edition from the create request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LiveGameSettings {
    pub(crate) expansion: bool,
    pub(crate) difficulty: u8,
    pub(crate) ladder: bool,
    pub(crate) edition: u8,
}

impl LiveGameSettings {
    pub(crate) const fn default_edition(expansion: bool) -> u8 {
        if expansion { 3 } else { 1 }
    }
}

/// The settings whose world data the data worker reads before it publishes the game: an
/// expansion game on Normal.
pub(crate) const PRELOADED_EXPANSION: bool = true;
pub(crate) const PRELOADED_DIFFICULTY: u8 = 0;
pub(crate) const PRELOADED_EDITION: u8 = 3;

enum RealmZones {
    Off,
    Pending(RealmIdentity),
    Bound(ConnectionId),
}

impl RealmZones {
    fn claim(&mut self, identity: &RealmIdentity, connection: ConnectionId) {
        // Use the store keys vouched by the realm. A matching display name on
        // another account must not consume the choice or open the rotation.
        if matches!(self, Self::Pending(expected) if expected == identity) {
            *self = Self::Bound(connection);
        }
    }

    fn choice(&self) -> (bool, Option<ConnectionId>) {
        match self {
            Self::Off => (false, None),
            Self::Pending(_) => (true, None),
            Self::Bound(id) => (true, Some(*id)),
        }
    }
}

impl LiveRealm {
    pub(crate) fn new(building: Receiver<io::Result<LiveWorld>>) -> Self {
        Self {
            zones: RealmZones::Off,
            initial_frame: 0,
            building: Some(building),
            built: None,
            world: None,
        }
    }

    pub(crate) fn note_frame(&mut self, frame: u32) {
        if self.world.is_none() {
            self.initial_frame = frame;
        }
    }

    /// Whether the first JoinAct can run: the world is installed or built (a failed build
    /// counts, the JoinAct then reports it).
    pub(crate) fn ready(&mut self) -> io::Result<bool> {
        if self.world.is_some() || self.built.is_some() {
            return Ok(true);
        }
        let building = self
            .building
            .as_ref()
            .ok_or_else(|| io::Error::other("realm live world was not created"))?;
        match building.try_recv() {
            Ok(built) => {
                self.built = Some(built);
                self.building = None;
                Ok(true)
            }
            Err(TryRecvError::Empty) => Ok(false),
            Err(TryRecvError::Disconnected) => Err(builder_ended()),
        }
    }

    /// The installed world, or the built one waiting for the first JoinAct.
    pub(crate) fn world_mut(&mut self) -> Option<&mut LiveWorld> {
        match (&mut self.world, &mut self.built) {
            (Some(world), _) | (None, Some(Ok(world))) => Some(world),
            _ => None,
        }
    }

    /// The game's world, installed at the first JoinAct: it counts dead bodies on the seats'
    /// player GUID counter. Waits for a build that is still running.
    pub(crate) fn install(&mut self, player_guids: &Arc<AtomicU32>) -> io::Result<&mut LiveWorld> {
        if self.world.is_none() {
            let built = match self.built.take() {
                Some(built) => built,
                None => {
                    let building = self
                        .building
                        .take()
                        .ok_or_else(|| io::Error::other("realm live world was not created"))?;
                    building.recv().map_err(|_| builder_ended())?
                }
            };
            let mut world = built?;
            world.set_initial_frame(self.initial_frame);
            world.set_player_guid_counter(Arc::clone(player_guids));
            self.world = Some(world);
        }
        Ok(self.world.as_mut().expect("installed above"))
    }

    /// The world installed at the first JoinAct.
    pub(crate) fn installed(&mut self) -> Option<&mut LiveWorld> {
        self.world.as_mut()
    }

    pub(crate) fn installed_ref(&self) -> Option<&LiveWorld> {
        self.world.as_ref()
    }

    pub(crate) fn pong_pending(&self, peer: Peer) -> bool {
        self.world.as_ref().is_some_and(|world| world.pong_pending(peer))
    }
}

fn builder_ended() -> io::Error {
    io::Error::other("realm live world builder ended without a world")
}

/// Build a world with the preloaded settings before releasing `published`.
/// On creation, reuse it if the expansion mode and difficulty match, applying
/// the requested ladder flag. Otherwise reload the data and rebuild. Closing
/// the game before creation discards the world.
///
/// Only the seed, settings and installed data affect the build. The seed is
/// forced or drawn from the clock, and no player sees the world before JoinAct.
pub(crate) fn spawn_live_world_builder<'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    data: crate::character::live_world::LiveData,
    data_root: DataRoot,
    forced_seed: u32,
    published: SyncSender<()>,
    created: Receiver<LiveGameSettings>,
    built: SyncSender<io::Result<LiveWorld>>,
) -> io::Result<()> {
    let preloaded = LiveGameSettings {
        expansion: PRELOADED_EXPANSION,
        difficulty: PRELOADED_DIFFICULTY,
        ladder: false,
        edition: PRELOADED_EDITION,
    };
    spawn_world_builder_for(
        scope, data, data_root, forced_seed, preloaded, published, created, built,
    )
}

/// [`spawn_live_world_builder`] whose world is built first for `prebuilt` instead of the
/// preloaded settings: a host that knows its game's settings before the create request builds
/// that game's world at once.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_world_builder_for<'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    data: crate::character::live_world::LiveData,
    data_root: DataRoot,
    forced_seed: u32,
    prebuilt: LiveGameSettings,
    published: SyncSender<()>,
    created: Receiver<LiveGameSettings>,
    built: SyncSender<io::Result<LiveWorld>>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("d2r-realm-world".into())
        .spawn_scoped(scope, move || {
            // Vendor sales cannot trigger Diablo Clone in realm games.
            build_world_for(
                data,
                None,
                &data_root,
                forced_seed,
                prebuilt,
                None,
                false,
                published,
                created,
                built,
            );
        })
        .map(drop)
}

/// The body of [`spawn_world_builder_for`] on the calling thread. `prepared` is a world built
/// before for `prebuilt` by [`LiveWorld::create_game`] with `forced_seed`; it stands in for
/// the first build. `diablo_clone_trigger` selects whether local vendor sales of a Stone of
/// Jordan trigger the standalone Diablo Clone event (`false` for realm games, `true` for
/// direct TCP/IP games).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_world_for(
    data: crate::character::live_world::LiveData,
    base_data: Option<crate::character::live_world::LiveData>,
    data_root: &DataRoot,
    forced_seed: u32,
    prebuilt: LiveGameSettings,
    prepared: Option<LiveWorld>,
    diablo_clone_trigger: bool,
    published: SyncSender<()>,
    created: Receiver<LiveGameSettings>,
    built: SyncSender<io::Result<LiveWorld>>,
) {
    let prebuilt_root = data_root.for_native_edition(prebuilt.edition);
    let live_for = |edition: u8| {
        if data_root.is_native_d2r() && edition != 3 {
            base_data.clone()
        } else {
            Some(data.clone())
        }
    };
    let prepared = prepared.filter(|world| world.built_for(&prebuilt_root, prebuilt.expansion, prebuilt.difficulty));
    let world = match prepared {
        Some(world) => Ok(world),
        None => {
            let started = std::time::Instant::now();
            let world = LiveWorld::create_game(
                live_for(prebuilt.edition),
                &prebuilt_root,
                prebuilt.expansion,
                prebuilt.difficulty,
                prebuilt.ladder,
                forced_seed,
            );
            eprintln!("game world built in {} ms", started.elapsed().as_millis());
            world
        }
    };
    drop(published);
    let Ok(settings) = created.recv() else {
        return;
    };
    let prebuilt_settings = (prebuilt.expansion, prebuilt.difficulty, prebuilt.edition);
    let prebuilt = world;
    let world = if (settings.expansion, settings.difficulty, settings.edition) == prebuilt_settings {
        prebuilt.map(|mut world| {
            world.set_ladder(settings.ladder);
            world
        })
    } else {
        drop(prebuilt);
        let target_root = data_root.for_native_edition(settings.edition);
        LiveWorld::create_game(
            live_for(settings.edition),
            &target_root,
            settings.expansion,
            settings.difficulty,
            settings.ladder,
            forced_seed,
        )
    };
    let world = world.map(|mut world| {
        world.set_diablo_clone_trigger(diablo_clone_trigger);
        world
    });
    // The frame thread may have stopped first; then the world is dropped here.
    let _ = built.send(world);
}

struct AttachedCharacter {
    peer: Peer,
    pending_unit_id: Option<NonZeroU32>,
    /// The unit ID of the accepted load.
    unit_id: Option<NonZeroU32>,
    application: Admission,
    saves: Option<CaptureSaves>,
    /// One in-flight payment per connection. No later commands can spend unconfirmed gold.
    sale: Option<Receiver<()>>,
    /// Latest death save captured while a previous death save was still queued.
    pending_death_save: Option<RealmSaveImage>,
    /// Egress can remove the player before the terminal writer finishes.
    cleanup_result: Option<io::Result<()>>,
    /// The account of the realm join, which the live-world client carries into the 0x5A join
    /// and departure events.
    account: String,
}

struct Game {
    name: String,
    expansion: bool,
    hardcore: bool,
    difficulty: u8,
    ladder: bool,
    edition: u8,
}

struct Control {
    store: Store,
    shared_stash: bool,
    gsid: u32,
    heartbeat: GsRecord,
    event_sequence: u32,
    write_saves: bool,
    catalogue: Option<Arc<Catalogue>>,
    /// Realm events held back on the exit path, written with the final heartbeat in one
    /// round trip (each sequential store reply waits on the realm store).
    exit_events: Option<Vec<Vec<u8>>>,
    /// The installed data of a `--live-world` host and its forced game seed.
    live_world: Option<(DataRoot, u32)>,
    /// The current live-world game's builder, which the create request starts.
    live_create: Option<SyncSender<LiveGameSettings>>,
}

struct HostedGame {
    game_id: u16,
    game: Option<Game>,
    membership: Ledger,
    committed: [Option<CommittedSave>; MAX_REALM_SEATS],
}

fn lifecycle_capacity(seats: usize) -> usize {
    // Keep the original buffer size for one- and two-seat hosts.
    LIFECYCLE_EVENTS_PER_SEAT * seats.max(2)
}

pub fn serve(config: Config) -> io::Result<()> {
    serve_with_options(config, false, None)
}

/// Serve an explicitly negotiated 3.4 private realm with paired account storage.
pub fn serve_with_stash(config: Config, shared_stash: bool) -> io::Result<()> {
    serve_with_options(config, shared_stash, None)
}

/// Serve a private realm with optional shared storage and an optional TLS 1.3 + `bnet-crypt-vm`
/// realm proof gate (`CAP_REALM_PROOF`).
pub fn serve_with_options(
    config: Config,
    shared_stash: bool,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
) -> io::Result<()> {
    if shared_stash && (!config.data_root.is_native_d2r() || !config.live_world || !config.write_saves) {
        return Err(invalid_input("shared stash requires a writable native realm"));
    }
    if realm_proof.is_some() && !config.live_world {
        return Err(invalid_input("realm proof requires a live world"));
    }
    if config.soj_threshold.is_some() {
        soj::check_options(config.live_world, config.write_saves)?;
    }
    if config.gsid == 0 || matches!(config.game_id, 0 | u16::MAX) {
        return Err(invalid_input(
            "realm mode needs a nonzero GSID and game ID in 1..=65534",
        ));
    }
    let last_id = last_game_id(config.game_id, config.game_count)?;
    let catalogue = Catalogue::new(config.public_d2gs_games, config.game_id..=last_id)?;
    if !(1..=MAX_REALM_SEATS).contains(&config.seats) {
        return Err(invalid_input("realm mode needs one to eight seats"));
    }
    let max_slots = if config.live_world {
        MAX_LIVE_GAME_SLOTS
    } else {
        MAX_GAME_SLOTS
    };
    if !(1..=max_slots).contains(&config.game_slots) {
        return Err(invalid_input(if config.live_world {
            "realm live worlds need 1 to 64 game slots"
        } else {
            "realm mode needs one or two live game slots"
        }));
    }
    let mut archives = config.data_root.open(true).map_err(io::Error::other)?;
    let (tables, profile) = if config.data_root.is_native_d2r() {
        if !config.live_world {
            return Err(invalid_input("native realm requires a live world"));
        }
        let mut profile = crate::tcpip::native_profile_with_stash(
            archives.data_build().map_err(io::Error::other)?,
            shared_stash,
        )?;
        if realm_proof.is_some() {
            profile = profile.with_realm_proof();
        }
        let rotw = Arc::new(NativeTables::read(&mut archives)?);
        let mut base_archives = config.data_root.for_native_edition(1).open(true).map_err(io::Error::other)?;
        let base = Arc::new(NativeTables::read(&mut base_archives)?);
        (Tables::Native { rotw, base }, Some(profile))
    } else {
        let tables = PreparedCharacterTables::read(&mut archives)?.with_carried_items(&mut archives)?;
        let profile = realm_proof
            .is_some()
            .then(d2_gs::d2r::Profile::extended_114d_proof);
        (Tables::Classic(tables), profile)
    };
    drop(archives);

    let listener = TcpListener::bind(config.listen)?;
    let listen = listener.local_addr()?;
    let advertised = match (config.advertised, listen) {
        (Some(address), _) | (None, SocketAddr::V4(address)) => address,
        (None, SocketAddr::V6(_)) => {
            return Err(invalid_input("realm mode needs an IPv4 advertised address"));
        }
    };
    if advertised.ip().is_unspecified() || advertised.port() == 0 {
        return Err(invalid_input(
            "realm advertised address must identify an IPv4 endpoint",
        ));
    }
    let heartbeat = GsRecord {
        ip: advertised.ip().octets(),
        game_port: advertised.port(),
        maxgame: config.game_slots as u32,
        live: 0,
        full: 0,
        labels: config.labels.into_bytes(),
    };
    let mut control = Control {
        shared_stash,
        store: if config.data_root.is_native_d2r() {
            Store::new_native(config.store_addr)
        } else {
            Store::new(config.store_addr)
        },
        gsid: config.gsid,
        heartbeat,
        event_sequence: 0,
        write_saves: config.write_saves,
        catalogue,
        exit_events: None,
        live_create: None,
        live_world: config.live_world.then(|| {
            (
                config.data_root.clone(),
                config
                    .game_seed
                    .unwrap_or(crate::seed::streams::FORCED_SEED_SENTINEL),
            )
        }),
    };
    let stop_at = StopAt {
        at: config
            .exit_after
            .map(|duration| {
                Instant::now()
                    .checked_add(duration)
                    .ok_or_else(|| invalid_input("realm stop interval is too long"))
            })
            .transpose()?,
        input_end: config.exit_on_input_end.then(watch_input_end).transpose()?,
    };

    // Even a single participating game needs the pool's relay for sales from other hosts.
    if config.live_world
        && (profile.is_some()
            || realm_proof.is_some()
            || config.game_slots > 1
            || config.seats == 1
            || config.soj_threshold.is_some())
    {
        return live_pool::serve(
            listener,
            profile,
            realm_proof,
            config.compression,
            &mut control,
            &tables,
            config.seats,
            config.game_slots,
            stop_at,
            config.game_id..=last_id,
            config.soj_threshold,
        );
    }
    if config.game_slots == MAX_GAME_SLOTS {
        return pool::serve(
            listener,
            config.compression,
            &mut control,
            &tables,
            config.seats,
            stop_at,
            config.game_id..=last_id,
        );
    }

    for game_id in config.game_id..=last_id {
        let mut game = HostedGame::new(game_id, 0);
        let first_game = game_id == config.game_id;
        if !first_game {
            if stop_at.due(Instant::now()) {
                return control.finish(&mut game);
            }
            // The previous game is closed and all of its workers have joined.
            control.heartbeat.live = 0;
            control.heartbeat.full = 0;
        }
        if !serve_game(
            &listener,
            config.compression,
            &mut control,
            &mut game,
            &tables,
            config.seats,
            stop_at,
            first_game,
            game_id < last_id,
        )? {
            break;
        }
    }
    Ok(())
}

fn last_game_id(first: u16, count: NonZeroU16) -> io::Result<u16> {
    first
        .checked_add(count.get() - 1)
        .filter(|last| *last < u16::MAX)
        .ok_or_else(|| invalid_input("realm game ID range must stay in 1..=65534"))
}

fn serve_game(
    listener: &TcpListener,
    compression: Compression,
    control: &mut Control,
    game: &mut HostedGame,
    tables: &Tables,
    capacity: usize,
    stop_at: StopAt,
    first_game: bool,
    more_games: bool,
) -> io::Result<bool> {
    let stop = StopHandle::default();
    let bank = SeatBank::new(capacity);
    let frame_window = Arc::clone(&bank.initial_frame_window);
    let bank = Mutex::new(bank);
    let promotion = PromotionGate::default();
    let (lifecycle, events) = sync_channel(lifecycle_capacity(capacity));
    let seats = ControlSeats {
        bank: &bank,
        lifecycle: &events,
        promotion: (capacity > 1).then_some(&promotion),
    };
    let catalogue = control.catalogue.clone();
    let game_id = game.game_id;
    let live_world = control.live_world.clone();
    // The live world's data tables and act generation load on the data worker, and its
    // world builds from them on the game's world builder; the control publishes the game
    // only after both: no join waits on the archives or the world build inside the frame
    // loop. The create request hands the builder the game's settings.
    let (live_loaded, live_ready) = sync_channel::<()>(1);
    let (live_create, live_created) = sync_channel::<LiveGameSettings>(1);
    let (live_built, live_building) = sync_channel::<io::Result<LiveWorld>>(1);
    control.live_create = live_world.is_some().then_some(live_create);

    thread::scope(|scope| {
        let stop = &stop;
        let bank = &bank;
        let promotion = &promotion;
        let frame_window = &frame_window;
        let worker = listener.try_clone().and_then(|data_listener| {
            thread::Builder::new()
                .name("d2r-realm-data".into())
                .spawn_scoped(scope, move || {
                    if let Some((data_root, forced_seed)) = &live_world {
                        let data = crate::character::live_world::LiveData::load(
                            data_root,
                            PRELOADED_EXPANSION,
                            PRELOADED_DIFFICULTY,
                        )?;
                        spawn_live_world_builder(
                            scope,
                            data,
                            data_root.clone(),
                            *forced_seed,
                            live_loaded,
                            live_created,
                            live_built,
                        )?;
                    } else {
                        drop(live_loaded);
                    }
                    if capacity == 1 && live_world.is_none() {
                        return run_single(
                            &data_listener,
                            compression,
                            stop,
                            bank,
                            &lifecycle,
                            frame_window,
                            catalogue.as_ref(),
                            game_id,
                        );
                    }
                    let mut application = RealmApplication {
                        bank,
                        promotion,
                        game_id,
                        game_edition: PRELOADED_EDITION,
                        catalogue,
                        attached: [const { None }; MAX_REALM_SEATS],
                        next_unit_id: Arc::new(AtomicU32::new(1)),
                        lifecycle,
                        stop,
                        window: frame_window,
                        frames: AnnouncedRealmFrames::default(),
                        live: live_world.map(|_| LiveRealm::new(live_building)),
                        soj: None,
                    };
                    multi_peer::run_realm_with_compression(
                        data_listener,
                        compression,
                        &SEAT_IDENTITIES[..capacity],
                        &mut application,
                        stop,
                    )
                })
        });
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                if !first_game {
                    let _ = control.finish(game);
                }
                return Err(error);
            }
        };

        let control_result = (|| {
            // The worker or the world builder drops its sender once the live data loaded and
            // the preloaded world built (or either failed).
            let _ = live_ready.recv();
            if first_game {
                control.publish()?;
            }
            if first_game {
                crate::host::announce(listener)?;
            } else if worker.is_finished() || stop_at.due(Instant::now()) {
                return Ok(());
            } else {
                control.publish()?;
            }
            control.poll(game, tables, &seats, stop_at, || worker.is_finished())
        })();
        // A game that closes before its create request releases the waiting builder.
        control.live_create = None;
        if let Some(catalogue) = &control.catalogue {
            catalogue.withdraw(game_id);
        }
        frame_window.finish();
        stop.request_stop();
        let data_result = worker
            .join()
            .map_err(|_| io::Error::other("realm data worker panicked"))
            .and_then(|result| result);
        let membership_result = game.finish_membership(control, &seats);
        let reopen = control_result
            .and(data_result)
            .and(membership_result)
            .and_then(|()| {
                if !more_games
                    || game.game.is_none()
                    || stop_at.due(Instant::now())
                {
                    return Ok(false);
                }
                // A data worker can finish before the control loop sees its retirement.
                // Only the joined and drained bank can confirm the game closed.
                Ok(seats.current()?.closed)
            });
        if matches!(reopen, Ok(true)) {
            match game.close(control) {
                Ok(()) => return Ok(true),
                Err(error) => {
                    // The close may have reached the store even if its reply failed.
                    let _ = control.finish(game);
                    return Err(error);
                }
            }
        }
        // Registration can fail after writing an available heartbeat but before adding
        // the GSID to the fleet. The final full heartbeat covers that partial write.
        let cleanup = control.finish(game);
        reopen.and(cleanup.map(|()| false))
    })
}

fn run_single(
    listener: &TcpListener,
    compression: Compression,
    stop: &StopHandle,
    bank: &Mutex<SeatBank<Admission>>,
    lifecycle: &SyncSender<Lifecycle>,
    frame_window: &InitialFrameWindow,
    catalogue: Option<&Arc<Catalogue>>,
    game_id: u16,
) -> io::Result<()> {
    // The one-seat runner accepts only one vouch during its lifetime.
    let peer = Peer {
        identity: SEAT_IDENTITIES[0],
        connection: ConnectionId(1),
    };
    let mut attached = false;
    let mut claim_error = None;
    let reader = catalogue.map(Catalogue::reader);
    let result = run_realm_once_with_game_clock_and_catalogue(
        listener,
        compression,
        stop,
        |request, deadline| {
            let (claim, now) =
                match try_attach_single(bank, peer.connection, request, deadline, Instant::now) {
                    Ok(Some(claim)) => claim,
                    Ok(None) => return RealmSessionClaim::Rejected,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        return RealmSessionClaim::Deferred;
                    }
                    Err(error) => {
                        claim_error = Some(error);
                        stop.request_stop();
                        return RealmSessionClaim::Rejected;
                    }
                };
            attached = true;
            let (ticket, application, saves) = match claim.announce(lifecycle, peer, now, None) {
                Ok(announced) => announced,
                Err(error) => {
                    claim_error = Some(error);
                    stop.request_stop();
                    return RealmSessionClaim::Rejected;
                }
            };
            let application = SingleRealmApplication {
                application,
                lifecycle: lifecycle.clone(),
                saves,
            };
            if let Some(catalogue) = catalogue {
                catalogue.set_attached_count(game_id, 1);
            }
            RealmSessionClaim::Accepted(ticket, Box::new(application))
        },
        &mut SingleRealmFrameWindow {
            window: frame_window,
            last_dispatch: 0,
            vacancy: EmptyGameAge::default(),
        },
        reader.as_deref(),
    );
    let retired = if attached {
        if let Some(catalogue) = catalogue {
            catalogue.withdraw(game_id);
        }
        relay_lifecycle(lifecycle, Lifecycle::Retired(peer))
    } else {
        Ok(())
    };
    claim_error.map_or(result, Err).and(retired)
}

fn try_attach_single<A>(
    bank: &Mutex<SeatBank<A>>,
    connection: ConnectionId,
    request: &JoinGame,
    deadline: Instant,
    now: impl FnOnce() -> Instant,
) -> io::Result<Option<(ClaimedCharacter<A>, Instant)>> {
    let mut bank = bank.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
        TryLockError::Poisoned(_) => io::Error::other("realm seat lock poisoned"),
    })?;
    let now = now();
    if now >= deadline {
        return Ok(None);
    }
    Ok(bank
        .attach(0, connection, request, now)
        .map(|claim| (claim, now)))
}

fn relay_lifecycle(sender: &SyncSender<Lifecycle>, event: Lifecycle) -> io::Result<()> {
    sender.try_send(event).map_err(|error| match error {
        TrySendError::Full(_) => io::Error::other("realm peer lifecycle queue exhausted"),
        TrySendError::Disconnected(_) => {
            io::Error::other("realm peer lifecycle queue disconnected")
        }
    })
}

impl ClaimedCharacter<Admission> {
    fn announce(
        mut self,
        sender: &SyncSender<Lifecycle>,
        peer: Peer,
        at: Instant,
        verified_entitlements: Option<u32>,
    ) -> io::Result<(JoinTicket, Admission, Option<CaptureSaves>)> {
        let member = self.fence.identity.clone().member(peer, &self.application);
        let stash = if self.application.stash().is_some() {
            let (version, bytes) = self.application.stash_mut()?.baseline.take()
                .ok_or_else(|| io::Error::other("shared realm character has no account fence"))?;
            Some(store::LoadedStash { version, bytes })
        } else {
            None
        };
        let committed = self.baseline.map(|bytes| CommittedSave {
            peer,
            stash,
            revision: self.fence.revision,
            fence: self.fence.clone(),
            checksum: match &self.application {
                Admission::Classic(_) => crate::character::RealmSaveImage::loaded_checksum(&bytes),
                Admission::Native(_) => 0,
            },
            stored: bytes.clone(),
            cached: bytes,
        });
        let saves = committed.as_ref().map(|_| CaptureSaves {
            peer,
            fence: self.fence,
            checkpoint_pending: Arc::new(AtomicBool::new(false)),
            death_pending: Arc::new(AtomicBool::new(false)),
        });
        relay_lifecycle(
            sender,
            Lifecycle::Attached {
                member,
                at,
                committed,
                verified_entitlements,
            },
        )?;
        Ok((self.ticket, self.application, saves))
    }
}

impl CaptureSaves {
    fn capture(&self, image: RealmSaveImage, checkpoint: Option<CheckpointPermit>) -> CapturedSave {
        CapturedSave {
            peer: self.peer,
            fence: self.fence.clone(),
            image,
            at: SystemTime::now(),
            checkpoint,
        }
    }

    fn relay(
        &self,
        sender: &SyncSender<Lifecycle>,
        image: Option<RealmSaveImage>,
        terminal: bool,
    ) -> io::Result<()> {
        let Some(image) = image else {
            return Ok(());
        };
        let checkpoint = if terminal {
            None
        } else {
            // Hold the permit until the controller finishes processing this image.
            if self.checkpoint_pending.swap(true, Ordering::AcqRel) {
                return Ok(());
            }
            Some(CheckpointPermit(Arc::clone(&self.checkpoint_pending)))
        };
        relay_lifecycle(sender, Lifecycle::Save(self.capture(image, checkpoint)))
    }

    /// Relay a death save on its own permit so an in-flight periodic checkpoint
    /// never drops it. If an earlier death save for the same peer is still in
    /// flight, return the image so the caller can flush it once the permit clears.
    fn relay_death(
        &self,
        sender: &SyncSender<Lifecycle>,
        image: RealmSaveImage,
    ) -> io::Result<Option<RealmSaveImage>> {
        if self.death_pending.swap(true, Ordering::AcqRel) {
            return Ok(Some(image));
        }
        let permit = CheckpointPermit(Arc::clone(&self.death_pending));
        relay_lifecycle(sender, Lifecycle::Death(self.capture(image, Some(permit))))?;
        Ok(None)
    }
}

impl Drop for CheckpointPermit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl CommittedSave {
    fn commit(
        &mut self,
        save: &CapturedSave,
        write: impl FnOnce(u64, &[u8], &[u8]) -> io::Result<SaveOutcome>,
    ) -> CommitResult {
        self.commit_image(save, false, write)
    }

    fn commit_sale(
        &mut self,
        save: &CapturedSave,
        mut write: impl FnMut(u64, &[u8], &[u8]) -> io::Result<SaveOutcome>,
    ) -> CommitResult {
        // Seal once so a lost reply retries the same transaction, including its timestamp.
        self.commit_image(save, true, |revision, original, snapshot| {
            soj::retry(|| write(revision, original, snapshot))
        })
    }

    fn commit_image(
        &mut self,
        save: &CapturedSave,
        force: bool,
        write: impl FnOnce(u64, &[u8], &[u8]) -> io::Result<SaveOutcome>,
    ) -> CommitResult {
        if self.peer != save.peer || self.fence != save.fence {
            return CommitResult::Skipped;
        }
        let updated = match save
            .image
            .seal_with_checksum(&self.cached, self.checksum, save.at)
        {
            Ok(Some((updated, checksum))) => {
                // Cache the normalized checksum before attempting the write.
                self.checksum = checksum;
                updated
            }
            // A sale at the gold cap or a stash-only change can leave the character
            // untouched. Fence the transaction with the exact image the writer matched,
            // which may differ from storage after a failed checkpoint.
            Ok(None) if force => self.cached.clone(),
            Ok(None) => return CommitResult::Skipped,
            Err(error) => return CommitResult::ImageError(error),
        };
        // Keep the old fence on a stale write or missing reply. If the store committed
        // the write but its reply was lost, the next changed save will be stale.
        let result = match write(self.revision, &self.stored, &updated) {
            Ok(SaveOutcome::Stored(revision)) => {
                self.revision = revision;
                self.stored = updated.clone();
                CommitResult::Stored(revision)
            }
            Ok(SaveOutcome::Stale) => CommitResult::Stale,
            Err(error) => CommitResult::StoreError(error),
        };
        // Suppress repeat submissions even if the store rejected this save.
        self.cached = updated;
        result
    }
}

impl Application for SingleRealmApplication {
    fn game_flags(&self) -> s2c::GameFlags {
        self.application.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.application.load()
    }

    fn queue_active_pongs(&self) -> bool {
        self.application.queue_active_pongs()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        true
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.application.advance(frame, commands)
    }

    fn save(&mut self) -> io::Result<()> {
        let image = self.application.take_realm_save_image();
        if let Some(saves) = &self.saves {
            saves.relay(&self.lifecycle, image, true)?;
        }
        Ok(())
    }

    fn save_periodic(&mut self) -> io::Result<()> {
        if let Some(saves) = &self.saves {
            saves.relay(&self.lifecycle, self.application.realm_save_image(), false)?;
        }
        Ok(())
    }
}

fn save_for_offer(lookup: io::Result<Option<LoadedCharacter>>) -> Option<LoadedCharacter> {
    match lookup {
        Ok(save) => save,
        Err(error) => {
            eprintln!("realm save lookup failed ({:?})", error.kind());
            None
        }
    }
}

impl Control {
    fn poll(
        &mut self,
        game: &mut HostedGame,
        tables: &Tables,
        seats: &ControlSeats<'_>,
        stop_at: StopAt,
        data_finished: impl Fn() -> bool,
    ) -> io::Result<()> {
        let mut next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
        let should_stop = |now: Instant| -> io::Result<bool> {
            if data_finished() || stop_at.due(now) {
                return Ok(true);
            }
            Ok(seats.current()?.expire_and_seal(now, seats.promotion))
        };
        loop {
            game.drain_lifecycle(self, seats)?;
            let now = Instant::now();
            if should_stop(now)? {
                return Ok(());
            }

            for event in game.membership.present(now) {
                self.publish_membership(game.game_id, event)?;
            }
            if now >= next_heartbeat {
                self.publish()?;
                next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
            }
            for _ in 0..REQUESTS_PER_PASS {
                game.drain_lifecycle(self, seats)?;
                if should_stop(Instant::now())? {
                    return Ok(());
                }
                let Some(packet) = self.store.pop_request(self.gsid)? else {
                    break;
                };
                self.handle(game, &packet, tables, seats)?;
            }
            thread::sleep(CONTROL_POLL);
        }
    }

    fn decode_request(&mut self, packet: &[u8]) -> io::Result<Option<Request>> {
        let decoded = if self.live_world.as_ref().is_some_and(|(root, _)| root.is_native_d2r()) {
            wire::decode_native_request(packet)
        } else {
            wire::decode_request(packet)
        };
        match decoded {
            Ok(DecodedRequest::Request(request)) => Ok(Some(request)),
            Ok(DecodedRequest::Refused { seqno, reply }) => {
                self.store.put_reply(seqno, &reply).map(|()| None)
            }
            Ok(DecodedRequest::Ignored) => Ok(None),
            Err(error) => {
                eprintln!("invalid realm request: {error}");
                Ok(None)
            }
        }
    }

    fn handle(
        &mut self,
        game: &mut HostedGame,
        packet: &[u8],
        tables: &Tables,
        seats: &ControlSeats<'_>,
    ) -> io::Result<()> {
        let Some(request) = self.decode_request(packet)? else {
            return Ok(());
        };
        let (result, created) = match &request.kind {
            RequestKind::Create(_) if game.game.is_some() => (SERVER_FULL, None),
            RequestKind::Create(create) => {
                let mut bank = seats.current()?;
                game.create(create, &mut bank);
                // Pass the settings to the builder at creation, before any player joins.
                if let Some(builder) = self.live_create.take() {
                    let _ = builder.try_send(LiveGameSettings {
                        expansion: create.expansion,
                        difficulty: create.difficulty,
                        ladder: create.ladder,
                        edition: create.edition,
                    });
                }
                self.heartbeat.live = 1;
                self.heartbeat.full = 1;
                (SUCCESS, Some(create))
            }
            RequestKind::Join(join) => return game.offer(self, &request, join, tables, seats),
        };
        self.store
            .put_reply(request.seqno, &request.reply(result, game.game_id))?;
        if let Some(create) = created {
            if let Some(catalogue) = &self.catalogue {
                catalogue.publish(0, game.game_id, &create.game_name, create.password.is_empty());
            }
            self.publish()?;
        }
        Ok(())
    }

    fn publish(&mut self) -> io::Result<()> {
        self.store
            .put_heartbeat(self.gsid, &wire::encode_heartbeat(&self.heartbeat)?)
    }

    fn next_event_sequence(&mut self) -> io::Result<u32> {
        self.event_sequence = self
            .event_sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("realm event sequence exhausted"))?;
        Ok(self.event_sequence)
    }

    fn publish_membership(&mut self, game_id: u16, event: Event) -> io::Result<()> {
        let mut packets = Vec::with_capacity(2);
        let update = match event.population_update() {
            Some(players) => self.next_event_sequence().map(|sequence| {
                packets.push(wire::encode_population_update(sequence, game_id, players));
            }),
            None => Ok(()),
        };
        let member = self
            .next_event_sequence()
            .map(|sequence| packets.push(event.encode(sequence, game_id)));
        let pushed = self.push_events(packets);
        update.and(member).and(pushed)
    }

    /// Appends realm events, or holds them for [`Control::end_exit`] on the exit path.
    fn push_events(&mut self, packets: Vec<Vec<u8>>) -> io::Result<()> {
        if let Some(held) = &mut self.exit_events {
            held.extend(packets);
            return Ok(());
        }
        let packets: Vec<&[u8]> = packets.iter().map(Vec::as_slice).collect();
        self.store.push_events(&packets)
    }

    /// Holds the events of the exit path until [`Control::end_exit`].
    fn begin_exit(&mut self) {
        self.exit_events.get_or_insert_with(Vec::new);
    }

    /// The final full heartbeat with the held events, in one round trip.
    fn end_exit(&mut self) -> io::Result<()> {
        self.heartbeat.live = 0;
        self.heartbeat.full = 1;
        let held = self.exit_events.take().unwrap_or_default();
        let packets: Vec<&[u8]> = held.iter().map(Vec::as_slice).collect();
        let heartbeat = wire::encode_heartbeat(&self.heartbeat)?;
        self.store.push_events_and_heartbeat(&packets, self.gsid, &heartbeat)
    }

    fn finish(&mut self, game: &mut HostedGame) -> io::Result<()> {
        self.begin_exit();
        let close = game.close(self);
        let heartbeat = self.end_exit();
        close.and(heartbeat)
    }
}

impl HostedGame {
    fn new(game_id: u16, identity_offset: usize) -> Self {
        Self {
            game_id,
            game: None,
            membership: Ledger::with_identity_offset(identity_offset),
            committed: [const { None }; MAX_REALM_SEATS],
        }
    }

    fn create(&mut self, create: &wire::Create, bank: &mut SeatBank<Admission>) {
        self.game = Some(Game {
            name: create.game_name.clone(),
            expansion: create.expansion,
            hardcore: create.hardcore,
            difficulty: create.difficulty,
            ladder: create.ladder,
            edition: create.edition,
        });
        bank.record_create();
    }

    fn offer(
        &mut self,
        control: &mut Control,
        request: &Request,
        join: &Join,
        tables: &Tables,
        seats: &ControlSeats<'_>,
    ) -> io::Result<()> {
        if let Some(offer) = self.prepare_offer(control, join, tables, seats)? {
            let version = offer.saved.revision;
            self.drain_lifecycle(control, seats)?;
            let mut bank = seats.current()?;
            let published =
                bank.acknowledge_offer(offer, join, Instant::now, seats.promotion, || {
                    control
                        .store
                        .put_reply(request.seqno, &request.reply(SUCCESS, self.game_id))
                })?;
            let closed = bank.closed;
            drop(bank);
            if closed && let Some(catalogue) = &control.catalogue {
                catalogue.withdraw(self.game_id);
            }
            if published {
                println!(
                    "realm staged a read-only save with a valid envelope at version {version}"
                );
                return Ok(());
            }
        }
        control
            .store
            .put_reply(request.seqno, &request.reply(REFUSED, self.game_id))
    }

    fn prepare_offer(
        &mut self,
        control: &mut Control,
        join: &Join,
        tables: &Tables,
        seats: &ControlSeats<'_>,
    ) -> io::Result<Option<PreparedOffer>> {
        let Some(game) = &self.game else {
            return Ok(None);
        };
        // realmd supplies the same backend ID in both JOINGAME fields. The public edge
        // token is minted later and is replaced with this ID before the backend sees it.
        if join.game_id != self.game_id
            || join.token != self.game_id
            || seats.promotion.is_some_and(PromotionGate::is_sealed)
        {
            return Ok(None);
        }
        let Some(slot) = seats.current()?.plan_offer(join, Instant::now()) else {
            return Ok(None);
        };
        let lookup = control
            .store
            .load_character(join.account.as_bytes(), join.character.as_bytes());
        let Some(save) = save_for_offer(lookup) else {
            return Ok(None);
        };
        let saved = LoadedSave {
            revision: save.version,
            baseline: control.write_saves.then(|| save.bytes.clone()),
        };
        let (ticket, mut application) = match Admission::from_realm_mode_save(
            save.bytes,
            self.game_id,
            &join.character,
            game.expansion,
            game.hardcore,
            game.difficulty,
            game.ladder,
            game.edition,
            tables,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                eprintln!("realm save refused: {error}");
                return Ok(None);
            }
        };
        if control.shared_stash {
            let Some(original) = saved.baseline.as_deref() else { return Ok(None) };
            let pair = control.store.load_pair(join.account.as_bytes(), join.character.as_bytes(), saved.revision, original);
            let Ok(Some(stash)) = pair else {
                eprintln!("realm refused unavailable or changed account storage");
                return Ok(None);
            };
            if let Err(error) = application.attach_stash(stash.bytes, Some(stash.version)) {
                eprintln!("realm stash refused: {error}");
                return Ok(None);
            }
        }
        let ticket = ticket.with_game_name(game.name.as_bytes())?;
        Ok(Some(PreparedOffer {
            slot,
            ticket,
            application,
            saved,
        }))
    }

    fn drain_lifecycle(
        &mut self,
        control: &mut Control,
        seats: &ControlSeats<'_>,
    ) -> io::Result<()> {
        let mut result = Ok(());
        for event in seats.lifecycle.try_iter() {
            let next = self.apply_lifecycle(control, seats, event);
            result = result.and(next);
        }
        result
    }

    fn apply_lifecycle(
        &mut self,
        control: &mut Control,
        seats: &ControlSeats<'_>,
        event: Lifecycle,
    ) -> io::Result<()> {
        let membership = match event {
            Lifecycle::Attached {
                member,
                at,
                committed,
                verified_entitlements,
            } => {
                if let Some(entitlements) = verified_entitlements {
                    let _ = control
                        .store
                        .put_account_entitlements(member.account.as_bytes(), entitlements);
                }
                let bank = seats.current()?;
                if !bank.owns_peer(member.peer)? {
                    return Err(io::Error::other("realm attached an unowned connection"));
                }
                self.committed[bank.index(member.peer.identity)?] = committed;
                self.membership.enter(member, at)
            }
            Lifecycle::Stash(save) => {
                return self.save_character(control, seats, save, SaveKind::Stash).map(|_| ());
            }
            Lifecycle::Save(save) => {
                let kind = if save.checkpoint.is_some() {
                    SaveKind::Periodic
                } else {
                    SaveKind::Terminal
                };
                return self.save_character(control, seats, save, kind).map(|_| ());
            }
            Lifecycle::Death(save) => {
                return self.save_character(control, seats, save, SaveKind::Death).map(|_| ());
            }
            Lifecycle::Cleanup(save, survivors) => {
                // Earlier queued saves determine the comparison baseline. The writer
                // reports delivery even when the store rejects or loses the write.
                if self.save_character(control, seats, save, SaveKind::Terminal)? {
                    for survivor in survivors {
                        self.save_character(control, seats, survivor, SaveKind::Cleanup)?;
                    }
                }
                return Ok(());
            }
            Lifecycle::Sale(save, contribution, receipt) => {
                return self.save_character(control, seats, save, SaveKind::Sale(contribution, receipt))
                    .map(|_| ());
            }
            Lifecycle::SojOccupied(entry) => {
                return entry.resolve(|scope| soj::retry(|| control.store.soj_enroll(scope)));
            }
            Lifecycle::Retired(peer) => {
                let mut bank = seats.current()?;
                bank.retire(peer)?;
                self.committed[bank.index(peer.identity)?] = None;
                self.membership.leave(peer)
            }
        };
        membership.map_or(Ok(()), |event| {
            control.publish_membership(self.game_id, event)
        })
    }

    fn save_character(
        &mut self,
        control: &mut Control,
        seats: &ControlSeats<'_>,
        save: CapturedSave,
        kind: SaveKind,
    ) -> io::Result<bool> {
        let pair = match &save.image {
            RealmSaveImage::Native { stash, .. } => stash.as_ref(),
            _ => None,
        };
        let fail_pair = || {
            if let Some(image) = pair {
                image.fail();
            }
        };
        if !control.write_saves {
            fail_pair();
            return Ok(false);
        }
        let action = matches!(&kind, SaveKind::Stash);
        let (terminal, phase, contribution) = match kind {
            SaveKind::Stash => (false, "stash", None),
            SaveKind::Terminal => (true, "terminal", None),
            SaveKind::Periodic => (false, "periodic", None),
            SaveKind::Death => (false, "death", None),
            SaveKind::Cleanup => (false, "cleanup", None),
            SaveKind::Sale(sale, receipt) => (false, "Stone sale", Some((sale, receipt))),
        };
        let index = {
            let mut bank = seats.current()?;
            if !bank.accept_save(save.peer, &save.fence, terminal) {
                fail_pair();
                eprintln!("realm skipped a {phase} save without a matching live seat");
                return Ok(false);
            }
            bank.index(save.peer.identity)?
        };
        let Some(committed) = &mut self.committed[index] else {
            fail_pair();
            eprintln!("realm skipped a {phase} save without a committed baseline");
            return Ok(false);
        };

        // A mismatched fence and a byte-identical save both skip the ordinary
        // writer. Only the latter may confirm a paired checkpoint.
        if control.shared_stash && (committed.peer != save.peer || committed.fence != save.fence) {
            fail_pair();
            return Ok(false);
        }

        // The lifecycle FIFO still holds this generation until Retired is processed.
        // No bank lock is held while sealing the image or contacting the store.
        let account = save.fence.identity.account.as_bytes();
        let character = save.fence.identity.character.as_bytes();
        let result = if control.shared_stash {
            if let Some(image) = pair && let Some(mut previous) = committed.stash.take() {
                let sale = contribution.as_ref().map(|(c, _)| (c.scope, c.sale));
                let force = action || sale.is_some() || previous.bytes.as_slice() != image.bytes.as_ref();
                let outcome = committed.commit_image(&save, force, |revision, baseline, bytes| {
                    let result = control.store.save_pair(account, character, revision, baseline,
                        bytes, &previous, &image.bytes, sale)?;
                    Ok(match result {
                        store::PairSaveOutcome::Stored { character, stash } => {
                            self.membership.record_save(save.peer, bytes);
                            previous.version = stash;
                            previous.bytes = image.bytes.to_vec();
                            SaveOutcome::Stored(character)
                        }
                        store::PairSaveOutcome::Stale => SaveOutcome::Stale,
                    })
                });
                // A failed paired write retires both fences. A later cleanup must
                // not accidentally persist a stale account or an unconfirmed sale.
                if matches!(outcome, CommitResult::Stored(_) | CommitResult::Skipped) {
                    committed.stash = Some(previous);
                    image.confirm();
                } else {
                    image.fail();
                }
                outcome
            } else {
                if let Some(image) = pair { image.fail(); }
                CommitResult::ImageError(io::Error::other("missing shared save fence"))
            }
        } else if let Some((contribution, _)) = &contribution {
            committed.commit_sale(&save, |revision, baseline, bytes| {
                self.membership.record_save(save.peer, bytes);
                control.store.save_character_with_soj(
                    account, character, revision, baseline, bytes,
                    contribution.scope, contribution.sale,
                )
            })
        } else {
            committed.commit(&save, |revision, baseline, bytes| {
                self.membership.record_save(save.peer, bytes);
                control.store.save_character(account, character, revision, baseline, bytes)
            })
        };
        if contribution.is_some() && !matches!(&result, CommitResult::Stored(_)) {
            // Do not let a later periodic or terminal save persist the removal on its
            // own. The last confirmed database image remains authoritative on rejoin.
            self.committed[index] = None;
            eprintln!("realm could not confirm a Stone sale, retiring its seller");
        }
        let delivered = result.delivered();
        match result {
            CommitResult::Skipped => {}
            CommitResult::ImageError(error) => {
                eprintln!("realm could not prepare a {phase} character save: {error}");
            }
            CommitResult::Stored(revision) => {
                if let Some((_, receipt)) = contribution {
                    // The client may already have left during shutdown.
                    let _ = receipt.try_send(());
                }
                println!("realm committed a {phase} character save at revision {revision}");
            }
            CommitResult::Stale => {
                eprintln!("realm skipped a stale {phase} character save");
            }
            CommitResult::StoreError(error) => {
                eprintln!("realm {phase} character save failed: {error}");
            }
        }
        Ok(delivered)
    }

    fn finish_membership(
        &mut self,
        control: &mut Control,
        seats: &ControlSeats<'_>,
    ) -> io::Result<()> {
        let mut result = self.drain_lifecycle(control, seats);
        // The worker is joined, so any remaining owner has lost its socket even
        // if it could not relay retirement. Fence by full generation here too.
        let attached = match seats.current() {
            Ok(bank) => bank.attached_peers(),
            Err(error) => return result.and(Err(error)),
        };
        for peer in attached {
            let next = self.apply_lifecycle(control, seats, Lifecycle::Retired(peer));
            result = result.and(next);
        }
        result
    }

    fn close(&mut self, control: &mut Control) -> io::Result<()> {
        if self.game.take().is_some() {
            if let Some(catalogue) = &control.catalogue {
                catalogue.withdraw(self.game_id);
            }
            control.next_event_sequence().and_then(|sequence| {
                control.push_events(vec![wire::encode_close_game(sequence, self.game_id)])
            })
        } else {
            Ok(())
        }
    }
}

impl ControlSeats<'_> {
    fn current(&self) -> io::Result<MutexGuard<'_, SeatBank<Admission>>> {
        self.bank
            .lock()
            .map_err(|_| io::Error::other("realm seat lock poisoned"))
    }
}

impl InitialFrameWindow {
    #[cfg(test)]
    const DORMANT: u8 = 0;
    const ARMED: u8 = 1;
    const DUE: u8 = 2;
    // The finish bit leaves the publication state available to the data clock.
    const FINISHED: u8 = 4;

    fn arm(&self) {
        self.0.store(Self::ARMED, Ordering::Release);
    }

    fn finish(&self) {
        self.0.fetch_or(Self::FINISHED, Ordering::AcqRel);
    }

    fn is_published(&self) -> bool {
        self.0.load(Ordering::Acquire) & (Self::ARMED | Self::DUE) != 0
    }

    fn is_armed(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::ARMED
    }

    fn mark_due(&self) {
        // A successful vouch or host shutdown may finish this window concurrently.
        let _ =
            self.0
                .compare_exchange(Self::ARMED, Self::DUE, Ordering::AcqRel, Ordering::Acquire);
    }

    fn is_due(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::DUE
    }

    fn dispatch_vacancy(
        &self,
        age: u32,
        now: u32,
        last_dispatch: &mut u32,
        vacancy: &mut EmptyGameAge,
    ) {
        if self.is_armed() && now.wrapping_sub(*last_dispatch) >= FRAME_MILLIS {
            *last_dispatch = now;
            self.sample_vacancy(age, now, vacancy);
        }
    }

    fn sample_vacancy(&self, age: u32, now: u32, vacancy: &mut EmptyGameAge) {
        // An armed generation has never acknowledged a grant, so no client can be registered.
        if vacancy.expired(age, now) {
            self.mark_due();
        }
    }

    /// Returns true while the worker should keep sampling its clock.
    #[cfg(test)]
    fn poll(&self, clock: &mut InitialFrameClock, elapsed_millis: impl FnOnce() -> u32) -> bool {
        let armed = match self.0.load(Ordering::Acquire) {
            Self::DORMANT => false,
            Self::ARMED => true,
            _ => return false,
        };
        if !clock.tick(elapsed_millis(), armed) {
            return true;
        }
        self.mark_due();
        false
    }
}

#[cfg(test)]
impl InitialFrameClock {
    fn tick(&mut self, elapsed_millis: u32, armed: bool) -> bool {
        // The host gate advances even before CREATE. The game frame starts with CREATE.
        if !self.gate.poll(elapsed_millis) || !armed {
            return false;
        }
        self.frame = self.frame.wrapping_add(1);
        // Dispatch follows a game tick but has its own throttle based on
        // wrapping, unmasked millisecond samples.
        if elapsed_millis.wrapping_sub(self.last_dispatch) < FRAME_MILLIS {
            return false;
        }
        self.last_dispatch = elapsed_millis;
        self.vacancy.expired(self.frame, elapsed_millis)
    }
}

impl AnnouncedRealmFrames {
    fn begin(&mut self, window: &InitialFrameWindow) {
        if window.is_published() {
            let age = self.age.unwrap_or_default().wrapping_add(1);
            self.age = Some(age);
            self.checkpoint = age.is_multiple_of(multi_peer::PERIODIC_SAVE_FRAMES);
        }
    }

    fn take_checkpoint(&mut self, watchdog_expired: bool) -> bool {
        std::mem::take(&mut self.checkpoint) || watchdog_expired
    }

    fn finish(&mut self, window: &InitialFrameWindow, now: u32) {
        // A frame without eligible survivors drops its periodic checkpoint.
        self.checkpoint = false;
        if let Some(age) = self.age {
            window.dispatch_vacancy(age, now, &mut self.last_vacancy_dispatch, &mut self.vacancy);
        }
    }
}

impl EmptyGameAge {
    fn expired(&mut self, frame: u32, now: u32) -> bool {
        // A sample of tick zero leaves the anchor unset until the next eligible scan.
        if self.since_tick == 0 {
            self.since_tick = now;
        }
        now.wrapping_sub(self.since_tick) > INITIAL_EMPTY_CREATE_MILLIS
            || (1500 < frame && frame < 7500)
    }
}

impl SeatBank<Admission> {
    fn acknowledge_offer(
        &mut self,
        offer: PreparedOffer,
        join: &Join,
        now: impl Fn() -> Instant,
        promotion: Option<&PromotionGate>,
        acknowledge: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<bool> {
        let PreparedOffer {
            slot,
            ticket,
            application,
            saved,
        } = offer;
        self.publish_offer(slot, now(), promotion, |seat| {
            seat.publish(join, ticket, application, saved, now, || {
                if !promotion.is_none_or(PromotionGate::begin_ack) {
                    return Ok(false);
                }
                acknowledge()?;
                Ok(true)
            })
        })
    }
}

impl<A> SeatBank<A> {
    fn new(capacity: usize) -> Self {
        Self::with_identity_offset(capacity, 0)
    }

    fn with_identity_offset(capacity: usize, identity_offset: usize) -> Self {
        Self {
            slots: [const { Seat::Unissued }; MAX_REALM_SEATS],
            capacity,
            identity_offset,
            closed: false,
            initial_frame_window: Arc::default(),
        }
    }

    fn identity(&self, index: usize) -> PeerIdentity {
        PeerIdentity((self.identity_offset + index + 1) as u16)
    }

    fn index(&self, identity: PeerIdentity) -> io::Result<usize> {
        usize::from(identity.0)
            .checked_sub(self.identity_offset + 1)
            .filter(|index| *index < self.capacity)
            .ok_or_else(|| io::Error::other("unknown realm seat identity"))
    }

    fn record_create(&mut self) {
        self.initial_frame_window.arm();
    }

    fn plan_offer(&self, join: &Join, now: Instant) -> Option<OfferSlot> {
        if self.closed {
            return None;
        }
        let slots = &self.slots[..self.capacity];
        // The raw logon has a character name but no account name. Reserve its folded
        // character name even if another account or save class would differ.
        if let Some((index, seat)) = slots.iter().enumerate().find(|(_, seat)| {
            seat.identity()
                .is_some_and(|identity| identity.character.eq_ignore_ascii_case(&join.character))
        }) {
            return seat.allows(join, now).then_some(OfferSlot {
                index,
                refresh: true,
            });
        }
        let index = slots
            .iter()
            .position(|seat| matches!(seat, Seat::Unissued))?;
        Some(OfferSlot {
            index,
            refresh: false,
        })
    }

    fn can_publish(&self, slot: OfferSlot) -> bool {
        !self.closed
            && matches!(
                (slot.refresh, &self.slots[slot.index]),
                (true, Seat::Pending(_)) | (false, Seat::Unissued)
            )
    }

    fn publish_offer(
        &mut self,
        slot: OfferSlot,
        now: Instant,
        promotion: Option<&PromotionGate>,
        publish: impl FnOnce(&mut Seat<A>) -> io::Result<bool>,
    ) -> io::Result<bool> {
        // Save preparation can outlive the empty-game or pending-grant deadline.
        if self.expire_and_seal(now, promotion) || !self.can_publish(slot) {
            return Ok(false);
        }
        let published = publish(&mut self.slots[slot.index])?;
        if published {
            // The final admission check precedes the bounded ACK. Its successful
            // publication completes the handoff even if the clock fired during the ACK.
            self.initial_frame_window.finish();
        }
        Ok(published)
    }

    fn attach(
        &mut self,
        index: usize,
        connection: ConnectionId,
        request: &JoinGame,
        now: Instant,
    ) -> Option<ClaimedCharacter<A>> {
        let vouch = self.slots[index].claim(request, now)?;
        let fence = SaveFence {
            identity: vouch.identity,
            revision: vouch.saved.revision,
        };
        self.slots[index] = Seat::Attached {
            fence: fence.clone(),
            connection,
            terminal_save_seen: false,
        };
        Some(ClaimedCharacter {
            ticket: vouch.ticket,
            application: vouch.application,
            fence,
            baseline: vouch.saved.baseline,
        })
    }

    fn expire(&mut self, now: Instant) -> bool {
        if self.initial_frame_window.is_due() {
            self.closed = true;
        }
        let slots = &mut self.slots[..self.capacity];
        let mut expired = false;
        for seat in slots.iter_mut() {
            if seat.expire(now) {
                expired = true;
                if self.capacity > 1 {
                    *seat = Seat::Unissued;
                }
            }
        }
        if expired
            && !slots
                .iter()
                .any(|seat| matches!(seat, Seat::Pending(_) | Seat::Attached { .. }))
        {
            self.closed = true;
        }
        self.closed
    }

    fn expire_and_seal(&mut self, now: Instant, promotion: Option<&PromotionGate>) -> bool {
        let closed = self.expire(now);
        // Publish terminal expiry under the bank lock before any control reply or CLOSE.
        if closed && let Some(promotion) = promotion {
            promotion.seal();
        }
        closed
    }

    fn owns_peer(&self, peer: Peer) -> io::Result<bool> {
        Ok(
            matches!(self.slots[self.index(peer.identity)?], Seat::Attached { connection, .. } if connection == peer.connection),
        )
    }

    fn accept_save(&mut self, peer: Peer, fence: &SaveFence, terminal: bool) -> bool {
        let Ok(index) = self.index(peer.identity) else {
            return false;
        };
        let Seat::Attached {
            fence: attached,
            connection,
            terminal_save_seen,
        } = &mut self.slots[index]
        else {
            return false;
        };
        if *connection != peer.connection || &*attached != fence || *terminal_save_seen {
            return false;
        }
        *terminal_save_seen = terminal;
        true
    }

    fn attached_peers(&self) -> Vec<Peer> {
        self.slots[..self.capacity]
            .iter()
            .enumerate()
            .filter_map(|(index, seat)| {
                let Seat::Attached { connection, .. } = seat else {
                    return None;
                };
                Some(Peer {
                    identity: self.identity(index),
                    connection: *connection,
                })
            })
            .collect()
    }

    fn retire(&mut self, peer: Peer) -> io::Result<()> {
        if !self.owns_peer(peer)? {
            return Err(io::Error::other("realm retired an unowned connection"));
        }
        let index = self.index(peer.identity)?;
        self.slots[index] = Seat::Unissued;
        self.closed |= !self.slots[..self.capacity]
            .iter()
            .any(|seat| matches!(seat, Seat::Attached { .. }));
        Ok(())
    }
}

impl<A> Seat<A> {
    fn identity(&self) -> Option<&RealmIdentity> {
        match self {
            Self::Pending(vouch) => Some(&vouch.identity),
            Self::Attached { fence, .. } => Some(&fence.identity),
            Self::Unissued | Self::Closed => None,
        }
    }

    fn allows(&self, join: &Join, now: Instant) -> bool {
        match self {
            Self::Unissued => true,
            Self::Pending(vouch) => {
                now < vouch.expires
                    && vouch.identity.account == join.account
                    && vouch.identity.character == join.character
            }
            Self::Attached { .. } | Self::Closed => false,
        }
    }

    fn publish(
        &mut self,
        join: &Join,
        ticket: JoinTicket,
        application: A,
        saved: LoadedSave,
        now: impl Fn() -> Instant,
        reply: impl FnOnce() -> io::Result<bool>,
    ) -> io::Result<bool> {
        // The data worker could have claimed the old grant during the store read.
        if !self.allows(join, now()) {
            return Ok(false);
        }
        // Hold the claim lock across the bounded ACK so a post-ACK logon sees the new grant.
        if !reply()? {
            return Ok(false);
        }
        *self = Self::Pending(Vouch {
            identity: RealmIdentity {
                account: join.account.clone(),
                character: join.character.clone(),
            },
            saved,
            ticket,
            application,
            expires: now() + VOUCH_LIFETIME,
        });
        Ok(true)
    }

    fn matches(&self, request: &JoinGame, now: Instant) -> bool {
        matches!(self, Self::Pending(vouch) if now < vouch.expires && vouch.ticket.matches_realm_logon(request))
    }

    fn claim(&mut self, request: &JoinGame, now: Instant) -> Option<Vouch<A>> {
        if !self.matches(request, now) {
            return None;
        }
        let Self::Pending(vouch) = std::mem::replace(self, Self::Closed) else {
            unreachable!("a matching logon requires a pending realm grant");
        };
        Some(vouch)
    }

    fn expire(&mut self, now: Instant) -> bool {
        if !matches!(self, Self::Pending(vouch) if now >= vouch.expires) {
            return false;
        }
        *self = Self::Closed;
        true
    }
}

impl MultiPeerApplication for RealmApplication<'_> {
    fn difficulty_scaling_request(&mut self, _peer: Peer, custom: Option<u8>) -> io::Result<()> {
        if let Some(world) = self.live.as_mut().and_then(LiveRealm::installed) {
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
        if let Some(world) = self.live.as_mut().and_then(LiveRealm::installed) {
            world.handle_mod_message(peer, channel_id, &payload);
        }
        Ok(())
    }

    fn take_mod_messages(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.live
            .as_mut()
            .and_then(LiveRealm::installed)
            .map_or_else(Vec::new, |world| world.take_mod_messages(peer))
    }

    fn take_injected_packets(&mut self, peer: Peer) -> Vec<Vec<u8>> {
        self.live
            .as_mut()
            .and_then(LiveRealm::installed)
            .map_or_else(Vec::new, |world| world.take_injected_packets(peer))
    }

    fn peer_unit_id(&self, peer: Peer) -> u32 {
        self.live
            .as_ref()
            .and_then(LiveRealm::installed_ref)
            .map_or(u32::from(peer.identity.0), |world| world.peer_unit_id(peer))
    }

    fn stash_request(&mut self, peer: Peer, request: d2_gs::stash::Request) -> io::Result<()> {
        let hero = self.attached[seat_index(peer.identity)?].as_mut()
            .filter(|c| c.peer == peer && c.saves.is_some() && c.sale.is_none())
            .ok_or_else(|| io::Error::other("missing writable realm character"))?;
        let world = self.live.as_mut().and_then(LiveRealm::installed)
            .ok_or_else(|| io::Error::other("no live realm world"))?;
        if hero.application.apply_stash(world, peer, request)? {
            // The controller must commit the exact accepted inventory, even if an
            // earlier periodic checkpoint is waiting. Defer this peer until then.
            hero.application.set_live_save(world.save_state(peer));
            let image = hero.application.realm_save_image()
                .ok_or_else(|| io::Error::other("missing paired account save"))?;
            let capture = hero.saves.as_ref().expect("checked realm save fence");
            relay_lifecycle(&self.lifecycle, Lifecycle::Stash(capture.capture(image, None)))?;
        }
        Ok(())
    }

    fn stash_output(&mut self, peer: Peer, final_save: bool) -> io::Result<Vec<Vec<u8>>> {
        self.character_mut(peer)?.application.stash_mut()?.output(final_save, Vec::new())
    }

    fn input_batch(&self, peer: Peer) -> multi_peer::InputBatch {
        if self.character(peer).is_ok_and(|character| character.sale.is_some()
            || character.application.stash().is_some_and(|s| s.pending())) {
            multi_peer::InputBatch::Deferred
        } else if self.soj.is_some() {
            multi_peer::InputBatch::ThroughSale
        } else {
            multi_peer::InputBatch::Normal
        }
    }

    fn realm_catalogue(&self) -> Option<Arc<RealmCatalogue>> {
        self.catalogue.as_ref().map(Catalogue::reader)
    }

    fn clock_announced_games(&self) -> bool {
        true
    }

    fn game_frame(&mut self, game_frame: u32) {
        if let Some(live) = &mut self.live {
            live.note_frame(game_frame);
        }
    }

    fn begin_announced_frame(&mut self) -> io::Result<()> {
        self.frames.begin(self.window);
        if let Some(soj) = &mut self.soj {
            soj.deliver(self.live.as_mut().and_then(LiveRealm::installed));
        }
        Ok(())
    }

    fn finish_announced_frame(&mut self, now: u32) {
        self.frames.finish(self.window, now);
    }

    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.character(peer)
            .expect("realm readiness requires an attached character")
            .application
            .game_flags()
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.character_mut(peer)?.load()
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.character(peer)
            .is_ok_and(|character| character.application.queue_active_pongs())
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        true
    }

    fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        for input in inputs {
            self.character_mut(input.peer)?
                .application
                .apply_command(&input.message);
            if let Some(world) = self.live.as_mut().and_then(|live| live.world.as_mut()) {
                world.apply(input.peer, &input.frame);
                if let Some(soj) = &self.soj {
                    let sales = world.take_realm_soj_sales();
                    if !sales.is_empty() {
                        // One input sells one item. Capture before another command or
                        // departure can change the inventory. Only control contacts the store.
                        let snapshot = match sales.as_slice() {
                            [sequence] => soj.contribution(*sequence).and_then(|contribution| {
                                world.realm_sale_snapshot(input.peer).map(|save| (contribution, save))
                            }),
                            _ => Err(io::Error::other("ambiguous Stone sale")),
                        };
                        let lifecycle = self.lifecycle.clone();
                        let seller = self.character_mut(input.peer)?;
                        let (receipt, waiting) = sync_channel(1);
                        seller.sale = Some(waiting);
                        let result = snapshot.and_then(|(contribution, save)| {
                            seller.application.set_live_save(save);
                            seller.record_sale(&lifecycle, contribution, receipt)
                        });
                        if let Err(error) = result {
                            // Dropping the receipt retires only this seller. Never
                            // persist the inventory change in a separate terminal save.
                            seller.saves = None;
                            eprintln!("realm could not submit a Stone sale: {error}");
                        }
                    }
                }
            }
        }
        Ok(Vec::new())
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.finish_save(peer, Vec::new())
    }

    fn save_on_cleanup(&mut self, peer: Peer) -> io::Result<()> {
        let survivors = self.cleanup_candidates(peer);
        self.finish_save(peer, survivors)
    }

    fn egress_client(
        &mut self,
        peer: Peer,
    ) -> Option<(crate::egress::frame::Client, Option<usize>)> {
        self.live.as_ref()?;
        let character = self.character(peer).ok()?;
        let unit_id = character.unit_id?;
        let player = character
            .application
            .live_player(unit_id)
            .inspect_err(|error| eprintln!("live world: character unavailable: {error}"))
            .ok()?;
        let mut client = player.client;
        client.account = character.account.as_bytes().to_vec();
        Some((client, character.application.load_priming_at()))
    }

    fn owns_egress_game(&self) -> bool {
        self.live.is_some()
    }

    fn join_act_pending(&mut self, peer: Peer) -> io::Result<bool> {
        let saved_act = self
            .character(peer)
            .map_or(0, |character| character.application.saved_act());
        let Some(live) = self.live.as_mut() else {
            return Ok(false);
        };
        if !live.ready()? {
            return Ok(true);
        }
        // Skip the act build for a character whose load will be refused.
        let needs_build = live
            .world_mut()
            .is_some_and(|world| !world.act_resident_or_building(saved_act));
        if needs_build
            && self
                .character(peer)
                .is_ok_and(|character| character.application.load_will_be_refused())
        {
            return Ok(false);
        }
        // Wait for the saved act to build in the background without installing the world.
        Ok(self
            .live
            .as_mut()
            .and_then(|live| live.world_mut())
            .is_some_and(|world| !world.join_act_ready(saved_act)))
    }

    fn live_admit(
        &mut self,
        peer: Peer,
        client: crate::egress::frame::Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: multi_peer::QueueLoad<'_>,
    ) -> Result<(), multi_peer::AdmitError> {
        let entered = self.enter(peer, client, bootstrap, priming_at, queue_load);
        if let Err(multi_peer::AdmitError::Rejected(_)) = &entered {
            // A linked seat departs in `link_retire` with the image the hub already has.
            self.character_mut(peer)?.saves = None;
            if let Some(world) = self.live.as_mut().and_then(LiveRealm::installed) {
                world.turn_away(peer);
            }
        }
        entered
    }

    fn live_eof_reason(&self, peer: Peer) -> Option<u8> {
        // The classic realm forces a timeout on EOF, so the event carries the account.
        match &self.character(peer).ok()?.application {
            Admission::Classic(_) => Some(multi_peer::DISCONNECT_TIMED_OUT),
            Admission::Native(_) => None,
        }
    }

    fn live_remove(&mut self, peer: Peer, departure: multi_peer::LiveDeparture) {
        // A leave can remove the player before the terminal write is acknowledged.
        // Capture the others before trade, party and quest cleanup changes them.
        let survivors = self.cleanup_candidates(peer);
        if let Some(soj) = &mut self.soj {
            soj.departed(peer);
        }
        if let Some(world) = self.live.as_mut().and_then(|live| live.world.as_mut()) {
            world.depart(peer, departure);
        }
        if !survivors.is_empty() {
            let result = self.finish_save(peer, survivors);
            if let Ok(character) = self.character_mut(peer) {
                character.cleanup_result = Some(result);
            }
        }
    }

    fn take_quest_leave(&mut self) -> Option<Peer> {
        self.live.as_mut()?.world.as_mut()?.take_quest_leave(None)
    }

    fn take_disconnect_requests(&mut self) -> Vec<(Peer, u8)> {
        let mut world = self.live.as_mut().and_then(|live| live.world.as_mut());
        let mut requests = world.as_deref_mut().map(LiveWorld::take_disconnect_requests).unwrap_or_default();
        for seller in self.attached.iter_mut().flatten() {
            let Some(receipt) = &seller.sale else { continue };
            let confirmed = match receipt.try_recv() {
                Ok(()) => true,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => false,
            };
            seller.sale = None;
            if let Some(world) = world.as_deref_mut() {
                world.finish_realm_sale(seller.peer, confirmed);
            }
            if !confirmed {
                // A failed receipt can mean the reply was lost after commit. Reload
                // the authoritative character on a new connection in either case.
                seller.saves = None;
                requests.push((seller.peer, multi_peer::DISCONNECT_TIMED_OUT));
            }
        }
        requests
    }

    fn live_queue(&mut self, peer: Peer, messages: &[ServerMessage]) {
        if let Some(world) = self.live.as_mut().and_then(|live| live.world.as_mut()) {
            world.queue(peer, messages);
        }
    }

    fn live_pong_pending(&self, peer: Peer) -> bool {
        self.live.as_ref().is_some_and(|live| live.pong_pending(peer))
    }

    fn live_frame(
        &mut self,
        game_frame: u32,
        room_output: BTreeMap<Peer, Vec<ServerMessage>>,
    ) -> io::Result<Vec<Peer>> {
        let Some(world) = self.live.as_mut().and_then(|live| live.world.as_mut()) else {
            return Ok(Vec::new());
        };
        let entered = world.frame(game_frame, room_output)?;
        if let Some(soj) = &mut self.soj {
            soj.entered(&entered, &self.lifecycle)?;
        }
        // Save the character immediately after processing the player's death,
        // without coalescing into an in-flight periodic checkpoint.
        let saves: Vec<_> = world
            .take_death_saves()
            .into_iter()
            .map(|peer| (peer, world.save_state(peer)))
            .collect();
        for (peer, save) in saves {
            let lifecycle = self.lifecycle.clone();
            let character = self.character_mut(peer)?;
            character.application.set_live_save(save);
            character.save_death(&lifecycle)?;
        }
        for character in self.attached.iter_mut().flatten() {
            character.flush_pending_death_save(&self.lifecycle)?;
        }
        Ok(entered)
    }

    fn live_flush(
        &mut self,
        peer: Peer,
        send_status_updates: bool,
        send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> crate::egress::flush::FlushOutcome {
        // Keep load completion queued until the ledger has ordered this entry.
        // A terminal flush never waits for the controller.
        if send_status_updates && self.soj.as_ref().is_some_and(|soj| soj.awaiting_entry(peer)) {
            return Default::default();
        }
        self.live
            .as_mut()
            .and_then(|live| live.world.as_mut())
            .map(|world| world.flush_with(peer, send_status_updates, send))
            .unwrap_or_default()
    }

    fn save_frame_checkpoints(
        &mut self,
        frame: u32,
        survivors: &mut dyn Iterator<Item = Peer>,
        watchdog_expiries: &[Peer],
    ) -> io::Result<()> {
        let ordinary = self.frames.take_checkpoint(!watchdog_expiries.is_empty());
        if ordinary || frame.is_multiple_of(crate::shared_stash::INTERVAL) {
            for peer in survivors {
                if self.character(peer)?.application.stash().is_some() {
                    self.character_mut(peer)?.application.stash_mut()?.checkpoint();
                } else if !ordinary {
                    continue;
                }
                if let Some(world) = self.live.as_mut().and_then(|live| live.world.as_mut()) {
                    let save = world.save_state(peer);
                    self.character_mut(peer)?.application.set_live_save(save);
                }
                self.character(peer)?.checkpoint(&self.lifecycle)?;
            }
        }
        Ok(())
    }

    fn retire(&mut self, peer: Peer) -> io::Result<()> {
        let slot = &mut self.attached[seat_index(peer.identity)?];
        if !slot
            .as_ref()
            .is_some_and(|character| character.peer == peer)
        {
            return Err(io::Error::other("realm retired an unknown character"));
        }
        *slot = None;
        let remaining = self.attached.iter().flatten().count();
        if remaining == 0 {
            // Order the last data owner's retirement against ACK start without the bank.
            // Control still needs the old seat to process its queued final save.
            self.promotion.seal();
        }
        if let Some(catalogue) = &self.catalogue {
            catalogue.set_attached_count(self.game_id, remaining);
        }
        let retired = relay_lifecycle(&self.lifecycle, Lifecycle::Retired(peer));
        if remaining == 0 {
            self.stop.request_stop();
        }
        retired
    }

    fn claim_realm(
        &mut self,
        connection: ConnectionId,
        request: &JoinGame,
        available: &[PeerIdentity],
    ) -> io::Result<RealmClaim> {
        self.claim_realm_at(connection, request, available, None, Instant::now)
    }

    fn claim_realm_verified(
        &mut self,
        connection: ConnectionId,
        request: &JoinGame,
        available: &[PeerIdentity],
        login: Option<&crate::realm_proof::VerifiedLogin>,
    ) -> io::Result<RealmClaim> {
        self.claim_realm_at(connection, request, available, login, Instant::now)
    }
}

impl RealmApplication<'_> {
    fn enter(
        &mut self,
        peer: Peer,
        client: crate::egress::frame::Client,
        bootstrap: &[ServerMessage],
        priming_at: Option<usize>,
        queue_load: multi_peer::QueueLoad<'_>,
    ) -> Result<(), multi_peer::AdmitError> {
        let character = self.character(peer)?;
        let unit_id = character
            .unit_id
            .ok_or_else(|| io::Error::other("live world admitted an unloaded character"))?;
        let player = character.application.live_player(unit_id).map_err(multi_peer::AdmitError::Rejected)?;
        let native = matches!(character.application, Admission::Native(_));
        let stash = character.application.stash().map(|s| s.value.clone());
        let live = self
            .live
            .as_mut()
            .ok_or_else(|| io::Error::other("realm game has no live world"))?;
        // The host parks JoinAct until the build finished (`join_act_pending`), so this
        // waits only for a caller that skipped that check.
        let (enabled, creator) = live.zones.choice();
        let world = live.install(&self.next_unit_id)?;
        if native {
            world.configure_terror_zones(enabled, creator);
        }
        if let Some(stash) = stash {
            world.validate_shared_stash(&player, &stash).map_err(multi_peer::AdmitError::Rejected)?;
        }
        world.stage_admit(peer, client, &player, bootstrap, priming_at, queue_load)?;
        if native {
            let original = world.save_state(peer);
            self.character_mut(peer)?
                .application
                .establish_baseline(original)
                .map_err(multi_peer::AdmitError::Rejected)?;
        }
        let world = self.live.as_mut().and_then(LiveRealm::installed).expect("installed above");
        world.commit_admit(peer)?;
        Ok(())
    }
    fn claim_realm_at(
        &mut self,
        connection: ConnectionId,
        request: &JoinGame,
        available: &[PeerIdentity],
        login: Option<&crate::realm_proof::VerifiedLogin>,
        now: impl FnOnce() -> Instant,
    ) -> io::Result<RealmClaim> {
        // The data thread also retires peers. Reject the generation before trying
        // the bank, which control may still be holding for a previously started ACK.
        if request.game_id != self.game_id || self.promotion.is_sealed() {
            return Ok(RealmClaim::Rejected);
        }
        if let Some(login) = login
            && !login.allows_native_edition(self.game_edition)
        {
            return Ok(RealmClaim::Rejected);
        }
        let mut bank = match self.bank.try_lock() {
            Ok(bank) => bank,
            Err(TryLockError::WouldBlock) => return Ok(RealmClaim::Deferred),
            Err(TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("realm seat lock poisoned"));
            }
        };
        if bank.closed {
            return Ok(RealmClaim::Rejected);
        }
        let now = now();
        let Some(index) = SEAT_IDENTITIES[..bank.capacity]
            .iter()
            .enumerate()
            .find_map(|(index, identity)| {
                (available.contains(identity) && bank.slots[index].matches(request, now))
                    .then_some(index)
            })
        else {
            return Ok(RealmClaim::Rejected);
        };
        if self.attached[index].is_some() {
            return Err(io::Error::other(
                "realm attempted to replace an attached connection",
            ));
        }
        let unit_id = NonZeroU32::new(self.next_unit_id.load(Ordering::Relaxed))
            .ok_or_else(|| io::Error::other("realm unit IDs exhausted"))?;
        let claim = bank
            .attach(index, connection, request, now)
            .expect("realm seat matches under the claim lock");
        let identity = SEAT_IDENTITIES[index];
        drop(bank);
        let peer = Peer {
            identity,
            connection,
        };
        if let Some(live) = &mut self.live {
            live.zones.claim(&claim.fence.identity, connection);
        }
        let account = claim.fence.identity.account.clone();
        let verified_entitlements = login.map(|l| l.entitlements);
        let (ticket, application, saves) =
            claim.announce(&self.lifecycle, peer, now, verified_entitlements)?;
        self.next_unit_id
            .store(unit_id.get().wrapping_add(1), Ordering::Relaxed);
        self.attached[index] = Some(AttachedCharacter {
            peer,
            pending_unit_id: Some(unit_id),
            unit_id: None,
            application,
            saves,
            sale: None,
            pending_death_save: None,
            cleanup_result: None,
            account,
        });
        if let Some(catalogue) = &self.catalogue {
            catalogue.set_attached_count(self.game_id, self.attached.iter().flatten().count());
        }
        Ok(RealmClaim::Accepted(AuthorizedPeer { identity, ticket }))
    }
}

impl AttachedCharacter {
    fn load(&mut self) -> io::Result<ApplicationLoad> {
        let unit_id = self
            .pending_unit_id
            .take()
            .ok_or_else(|| io::Error::other("realm character already attempted to load"))?;
        self.unit_id = Some(unit_id);
        self.application.load_for_peer(unit_id)
    }

    fn save(&mut self, lifecycle: &SyncSender<Lifecycle>, survivors: Vec<CapturedSave>) -> io::Result<()> {
        self.pending_death_save = None;
        let Some(image) = self.application.take_realm_save_image() else {
            return Ok(());
        };
        let Some(capture) = &self.saves else {
            return Ok(());
        };
        if survivors.is_empty() {
            capture.relay(lifecycle, Some(image), true)
        } else {
            relay_lifecycle(lifecycle, Lifecycle::Cleanup(capture.capture(image, None), survivors))
        }
    }

    fn record_sale(
        &self,
        lifecycle: &SyncSender<Lifecycle>,
        contribution: soj::Contribution,
        receipt: SyncSender<()>,
    ) -> io::Result<()> {
        let capture = self.saves.as_ref().ok_or_else(|| io::Error::other("missing seller fence"))?;
        let image = self.application.realm_save_image()
            .ok_or_else(|| io::Error::other("missing seller save"))?;
        // Never coalesce a sale with an in-flight periodic checkpoint.
        let save = capture.capture(image, None);
        relay_lifecycle(lifecycle, Lifecycle::Sale(save, contribution, receipt))
    }

    fn checkpoint(&self, lifecycle: &SyncSender<Lifecycle>) -> io::Result<()> {
        self.saves.as_ref().map_or(Ok(()), |saves| {
            saves.relay(lifecycle, self.application.realm_save_image(), false)
        })
    }

    fn save_death(&mut self, lifecycle: &SyncSender<Lifecycle>) -> io::Result<()> {
        let Some(image) = self.application.realm_save_image() else {
            return Ok(());
        };
        let Some(saves) = &self.saves else {
            return Ok(());
        };
        self.pending_death_save = saves.relay_death(lifecycle, image)?;
        Ok(())
    }

    fn flush_pending_death_save(&mut self, lifecycle: &SyncSender<Lifecycle>) -> io::Result<()> {
        let Some(image) = self.pending_death_save.take() else {
            return Ok(());
        };
        let Some(saves) = &self.saves else {
            return Ok(());
        };
        self.pending_death_save = saves.relay_death(lifecycle, image)?;
        Ok(())
    }
}

impl RealmApplication<'_> {
    fn cleanup_candidates(&mut self, peer: Peer) -> Vec<CapturedSave> {
        if self.stop.is_requested() || !self.character(peer).is_ok_and(|c| c.saves.is_some()) {
            return Vec::new();
        }
        // Admission probes have no live clients. Only this world's current
        // connections can participate, including when a seat has been reused.
        let Some(world) = self.live.as_mut().and_then(LiveRealm::installed) else {
            return Vec::new();
        };
        world.cleanup_peers(peer).into_iter().filter_map(|other| {
            let character = self.attached[seat_index(other.identity).ok()?].as_mut()?;
            if character.peer != other {
                return None;
            }
            let capture = character.saves.as_ref()?;
            character.application.set_live_save(world.save_state(other));
            let image = character.application.realm_save_image()?;
            // This conditional image travels in the terminal event. It neither
            // consumes a periodic permit nor supersedes a pending checkpoint.
            Some(capture.capture(image, None))
        }).collect()
    }

    fn finish_save(&mut self, peer: Peer, survivors: Vec<CapturedSave>) -> io::Result<()> {
        if let Some(result) = self.character_mut(peer)?.cleanup_result.take() {
            return result;
        }
        let lifecycle = self.lifecycle.clone();
        if let Some(world) = self.live.as_mut().and_then(LiveRealm::installed) {
            let save = world.save_state(peer);
            world.forget(peer);
            self.character_mut(peer)?.application.set_live_save(save);
        }
        self.character_mut(peer)?.save(&lifecycle, survivors)
    }

    fn character(&self, peer: Peer) -> io::Result<&AttachedCharacter> {
        self.attached[seat_index(peer.identity)?]
            .as_ref()
            .filter(|character| character.peer == peer)
            .ok_or_else(|| io::Error::other("realm character is not attached to this connection"))
    }

    fn character_mut(&mut self, peer: Peer) -> io::Result<&mut AttachedCharacter> {
        self.attached[seat_index(peer.identity)?]
            .as_mut()
            .filter(|character| character.peer == peer)
            .ok_or_else(|| io::Error::other("realm character is not attached to this connection"))
    }
}

fn seat_index(identity: PeerIdentity) -> io::Result<usize> {
    SEAT_IDENTITIES
        .iter()
        .position(|candidate| *candidate == identity)
        .ok_or_else(|| io::Error::other("unknown realm seat identity"))
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, time::UNIX_EPOCH};

    use super::*;
    use d2_save::save_header::{HEADER_LEN, MAGIC, VERSION, checksum};
    use d2_gs::{d2gs::GameLogon, d2gs_messages::ClientMessage};

    struct Probe;
    const TEST_REVISION: u64 = 17;

    #[test]
    fn sequential_game_ids_stay_below_the_reserved_token_without_wrapping() {
        let two = NonZeroU16::new(2).unwrap();
        let three = NonZeroU16::new(3).unwrap();
        assert_eq!(last_game_id(65_534, NonZeroU16::MIN).unwrap(), 65_534);
        assert_eq!(last_game_id(65_533, two).unwrap(), 65_534);
        for (start, count) in [(65_534, two), (65_534, three), (2, NonZeroU16::MAX)] {
            assert_eq!(
                last_game_id(start, count).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    fn logon(hash: u32) -> JoinGame {
        let bytes = GameLogon {
            game_hash: hash,
            game_token: 41_001,
            character_class: 1,
            locale: 0,
            character_name: "RealmProbe",
        }
        .encode()
        .unwrap();
        let ClientMessage::JoinGame(request) = ClientMessage::decode(&bytes).unwrap() else {
            panic!("expected GAMELOGON");
        };
        request
    }

    fn fixture_join() -> Join {
        Join {
            game_id: 41_001,
            token: 41_001,
            character: "RealmProbe".into(),
            account: "ProbeAccount".into(),
            guild_tag: Vec::new(),
        }
    }

    fn ticket(join: &Join) -> JoinTicket {
        JoinTicket::for_character(0, 41_001, &join.character, 1).unwrap()
    }

    fn grant(seat: &mut Seat<Probe>, join: &Join, now: Instant) -> bool {
        seat.publish(
            join,
            ticket(join),
            Probe,
            loaded_save(),
            || now,
            || Ok(true),
        )
        .unwrap()
    }

    #[test]
    fn one_seat_claim_defers_during_ack_and_checks_the_original_deadline() {
        let started = Instant::now();
        let deadline = started + Duration::from_secs(5);
        let mut seats = SeatBank::new(1);
        assert!(grant(&mut seats.slots[0], &fixture_join(), started));
        let bank = Mutex::new(seats);
        let request = logon(0);
        let ack = bank.lock().unwrap();
        let deferred = try_attach_single(&bank, ConnectionId(1), &request, deadline, || {
            panic!("busy claim must return before sampling time")
        });
        assert!(matches!(deferred, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
        drop(ack);

        let expired = try_attach_single(&bank, ConnectionId(1), &request, deadline, || deadline);
        assert!(matches!(expired, Ok(None)));

        let later_deadline = deadline + Duration::from_secs(1);
        let fresh = try_attach_single(&bank, ConnectionId(2), &request, later_deadline, || {
            deadline
        });
        assert!(matches!(fresh, Ok(Some((_, at))) if at == deadline));
    }

    fn loaded_save() -> LoadedSave {
        LoadedSave {
            revision: TEST_REVISION,
            baseline: None,
        }
    }

    fn capture_fixture(index: usize, connection: u64) -> CaptureSaves {
        let join = fixture_join();
        CaptureSaves {
            peer: Peer {
                identity: SEAT_IDENTITIES[index],
                connection: ConnectionId(connection),
            },
            fence: SaveFence {
                identity: RealmIdentity {
                    account: join.account,
                    character: join.character,
                },
                revision: TEST_REVISION,
            },
            checkpoint_pending: Arc::new(AtomicBool::new(false)),
            death_pending: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn baseline_fixture() -> Vec<u8> {
        let mut bytes = vec![0_u8; HEADER_LEN];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        let checksum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }

    #[test]
    fn save_lookup_results_select_whether_an_offer_can_be_prepared() {
        for kind in [
            io::ErrorKind::InvalidData,
            io::ErrorKind::UnexpectedEof,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::TimedOut,
        ] {
            assert!(save_for_offer(Err(io::Error::from(kind))).is_none());
        }
        assert!(save_for_offer(Ok(None)).is_none());

        let bytes = baseline_fixture();
        let saved = save_for_offer(Ok(Some(LoadedCharacter {
            version: TEST_REVISION,
            bytes: bytes.clone(),
        })))
        .unwrap();
        assert_eq!(saved.version, TEST_REVISION);
        assert_eq!(saved.bytes, bytes);
    }

    pub(super) fn fixture_image(changed: bool) -> RealmSaveImage {
        let mut records = [0; 64];
        if changed {
            records[..4].copy_from_slice(&[0x24, 0x80, 0, 0]);
        }
        RealmSaveImage::from_fixture_records(records)
    }

    fn save_event(receiver: &Receiver<Lifecycle>) -> CapturedSave {
        let Lifecycle::Save(mut save) = receiver.try_recv().unwrap() else {
            panic!("expected a save event");
        };
        save.at = UNIX_EPOCH + Duration::from_secs(123);
        save
    }

    fn committed_fixture(capture: &CaptureSaves, bytes: Vec<u8>) -> CommittedSave {
        CommittedSave {
            stash: None,
            peer: capture.peer,
            fence: capture.fence.clone(),
            revision: capture.fence.revision,
            checksum: RealmSaveImage::loaded_checksum(&bytes),
            stored: bytes.clone(),
            cached: bytes,
        }
    }

    fn fresh_realm_fixture(version: u32, status: u8) -> (Tables, Join, Vec<u8>) {
        let install = std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        let mut archives =
            crate::data_source::DataSource::open_legacy(std::path::Path::new(&install), true)
                .unwrap();
        let tables = Tables::Classic(PreparedCharacterTables::read(&mut archives).unwrap());
        let join = fixture_join();
        let mut fresh = baseline_fixture();
        fresh[4..8].copy_from_slice(&version.to_le_bytes());
        fresh[20..20 + join.character.len()].copy_from_slice(join.character.as_bytes());
        fresh[36] = status;
        fresh[43] = 1;
        let sum = checksum(&fresh);
        fresh[12..16].copy_from_slice(&sum.to_le_bytes());
        (tables, join, fresh)
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn fresh_realm_save_uses_the_created_player_and_fences_the_original_header() {
        use d2_gs::d2gs_messages::c2s::BindHotkey;
        use d2_save::save_header::SaveHeader;

        let (tables, join, fresh) = fresh_realm_fixture(VERSION, 0x21);
        let admit = |bytes| {
            Admission::from_realm_mode_save(
                bytes, join.game_id, &join.character, true, false, 0, false, 3, &tables,
            )
            .unwrap()
            .1
        };

        for checkpoint_first in [false, true] {
            let capture = capture_fixture(0, 1);
            let mut committed = committed_fixture(&capture, fresh.clone());
            let (lifecycle, events) = sync_channel(lifecycle_capacity(1));
            let mut app = SingleRealmApplication {
                application: admit(fresh.clone()),
                lifecycle,
                saves: Some(capture),
            };
            assert!(app.application.realm_save_image().is_none());
            assert!(!matches!(app.load().unwrap(), ApplicationLoad::Refused(_)));
            if checkpoint_first {
                app.save_periodic().unwrap();
            }
            app.application
                .apply_command(&ClientMessage::BindHotkey(BindHotkey {
                    skill: 0,
                    left: true,
                    hotkey: 0,
                    item_id: u32::MAX,
                }));
            // Both images may be queued before the controller acknowledges the first.
            app.save().unwrap();
            assert!(app.application.realm_save_image().is_none());
            let first = save_event(&events);
            assert_eq!(first.checkpoint.is_some(), checkpoint_first);
            assert!(matches!(
                committed.commit(&first, |revision, expected, updated| {
                    assert_eq!(revision, TEST_REVISION);
                    assert_eq!(expected, fresh.as_slice());
                    assert!(updated.len() > HEADER_LEN);
                    let header = SaveHeader::parse(updated).unwrap();
                    assert_eq!(header.status, 0x20);
                    assert_eq!(header.level, 1);
                    assert_eq!(header.saved_acts, [0x80, 0, 0]);
                    Ok(SaveOutcome::Stored(revision + 1))
                }),
                CommitResult::Stored(_)
            ));
            if checkpoint_first {
                let checkpoint = committed.stored.clone();
                assert!(matches!(
                    committed.commit(&first, |_, _, _| panic!("unchanged checkpoint")),
                    CommitResult::Skipped
                ));
                let terminal = save_event(&events);
                assert!(terminal.checkpoint.is_none());
                assert!(matches!(
                    committed.commit(&terminal, |revision, expected, _| {
                        assert_eq!(revision, TEST_REVISION + 1);
                        assert_eq!(expected, checkpoint.as_slice());
                        Ok(SaveOutcome::Stored(revision + 1))
                    }),
                    CommitResult::Stored(_)
                ));
            }
            assert_eq!(&committed.stored[0x38..0x3c], &[0, 0x80, 0, 0]);
            let mut rejoined = admit(committed.stored);
            assert!(!matches!(
                rejoined.load().unwrap(),
                ApplicationLoad::Refused(_)
            ));
            let player = rejoined.live_player(NonZeroU32::MIN).unwrap();
            assert!(player.client.refresh_inventory);
        }
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn failed_v92_upgrade_suppresses_repeats_and_keeps_the_original_fence() {
        use d2_gs::d2gs_messages::c2s::BindHotkey;
        use d2_save::save_header::SaveHeader;

        let (tables, join, original) = fresh_realm_fixture(92, 0x01);
        let (_, mut app) = Admission::from_realm_mode_save(
            original.clone(), join.game_id, &join.character, false, false, 0, false, 1, &tables,
        )
        .unwrap();
        assert!(!matches!(app.load().unwrap(), ApplicationLoad::Refused(_)));
        let capture = capture_fixture(0, 1);
        let mut first = capture.capture(app.realm_save_image().unwrap(), None);
        first.at = UNIX_EPOCH + Duration::from_secs(123);
        let mut repeat = capture.capture(app.realm_save_image().unwrap(), None);
        repeat.at = first.at + Duration::from_secs(1);
        app.apply_command(&ClientMessage::BindHotkey(BindHotkey {
            skill: 0,
            left: true,
            hotkey: 0,
            item_id: u32::MAX,
        }));
        let mut changed = capture.capture(app.realm_save_image().unwrap(), None);
        changed.at = repeat.at;

        for lost_reply in [false, true] {
            let mut committed = committed_fixture(&capture, original.clone());
            let result = committed.commit(&first, |revision, expected, updated| {
                assert_eq!(revision, TEST_REVISION);
                assert_eq!(expected, original.as_slice());
                assert!(updated.len() > HEADER_LEN);
                assert_eq!(&updated[4..8], &VERSION.to_le_bytes());
                assert_eq!(SaveHeader::parse(updated).unwrap().status & 1, 0);
                if lost_reply {
                    Err(io::Error::other("lost reply"))
                } else {
                    Ok(SaveOutcome::Stale)
                }
            });
            assert!(matches!(
                (lost_reply, result),
                (true, CommitResult::StoreError(_)) | (false, CommitResult::Stale)
            ));
            assert_eq!(committed.stored, original);
            assert_eq!(committed.revision, TEST_REVISION);
            assert_eq!(
                committed.checksum,
                RealmSaveImage::loaded_checksum(&committed.cached)
            );
            assert!(matches!(
                committed.commit(&repeat, |_, _, _| panic!("unchanged upgrade")),
                CommitResult::Skipped
            ));
            assert!(matches!(
                committed.commit(&changed, |revision, expected, updated| {
                    assert_eq!(revision, TEST_REVISION);
                    assert_eq!(expected, original.as_slice());
                    assert_eq!(&updated[4..8], &VERSION.to_le_bytes());
                    assert_eq!(&updated[0x38..0x3c], &[0, 0x80, 0, 0]);
                    Ok(SaveOutcome::Stored(revision + 1))
                }),
                CommitResult::Stored(_)
            ));
            assert_eq!(committed.revision, TEST_REVISION + 1);
            assert_eq!(committed.stored, committed.cached);
        }
    }

    #[test]
    fn commit_follows_the_realm_writer_hash_and_snapshot_order() {
        // A timestamp change alone skips the write. A durable change updates the
        // normalized hash before the write, but only a confirmed write advances the fence.
        let baseline = baseline_fixture();
        let capture = capture_fixture(0, 1);
        let (sender, receiver) = sync_channel(lifecycle_capacity(1));
        let mut committed = committed_fixture(&capture, baseline.clone());
        let seeded = committed.checksum;
        assert_eq!(seeded, RealmSaveImage::loaded_checksum(&baseline));

        capture
            .relay(&sender, Some(fixture_image(false)), true)
            .unwrap();
        assert!(matches!(
            committed.commit(&save_event(&receiver), |_, _, _| panic!("time-only save")),
            CommitResult::Skipped
        ));
        assert_eq!(committed.checksum, seeded);

        capture
            .relay(&sender, Some(fixture_image(true)), true)
            .unwrap();
        let changed = save_event(&receiver);
        let mut attempted = None;
        assert!(matches!(
            committed.commit(&changed, |_, _, updated| {
                attempted = Some(updated.to_vec());
                Err(io::Error::other("lost reply"))
            }),
            CommitResult::StoreError(_)
        ));
        let attempted = attempted.unwrap();
        assert_eq!(
            committed.checksum,
            RealmSaveImage::loaded_checksum(&attempted)
        );
        assert_ne!(committed.checksum, seeded);
        assert_eq!(committed.stored, baseline);
        assert_eq!(committed.cached, attempted);

        let mut stored = committed_fixture(&capture, baseline.clone());
        assert!(matches!(
            stored.commit(&changed, |revision, _, _| Ok(SaveOutcome::Stored(
                revision + 1
            ))),
            CommitResult::Stored(_)
        ));
        assert_eq!(stored.stored, attempted);
        assert_eq!(stored.checksum, RealmSaveImage::loaded_checksum(&attempted));
        capture
            .relay(&sender, Some(fixture_image(true)), true)
            .unwrap();
        assert!(matches!(
            stored.commit(&save_event(&receiver), |_, _, _| panic!(
                "unchanged after store"
            )),
            CommitResult::Skipped
        ));
    }

    #[test]
    fn unchanged_stone_sale_fences_retries_and_late_checkpoints() {
        let baseline = baseline_fixture();
        let capture = capture_fixture(0, 1);
        let mut committed = committed_fixture(&capture, baseline.clone());
        let (sender, receiver) = sync_channel(lifecycle_capacity(1));
        capture.relay(&sender, Some(fixture_image(false)), true).unwrap();
        let sale = save_event(&receiver);
        // The seller can leave before control sees the sale acknowledgement.
        for terminal in [false, true] {
            capture.relay(&sender, Some(fixture_image(false)), terminal).unwrap();
        }
        let mut attempts = 0;
        let result = committed.commit_sale(&sale, |revision, original, snapshot| {
            assert_eq!(revision, TEST_REVISION);
            assert_eq!(original, &baseline);
            assert_eq!(snapshot, original);
            attempts += 1;
            if attempts == 1 {
                Err(io::Error::other("lost sale reply"))
            } else {
                Ok(SaveOutcome::Stored(revision + 1))
            }
        });
        assert!(matches!(result, CommitResult::Stored(18)));
        assert_eq!(attempts, 2);
        for terminal in [false, true] {
            let mut late = save_event(&receiver);
            assert_eq!(late.checkpoint.is_none(), terminal);
            late.at += Duration::from_secs(10);
            assert!(matches!(
                committed.commit(&late, |_, _, _| panic!("duplicate checkpoint")),
                CommitResult::Skipped
            ));
        }
        assert_eq!(committed.revision, TEST_REVISION + 1);
        assert_eq!(committed.stored, baseline);
        assert_eq!(committed.cached, baseline);
    }

    #[test]
    fn unchanged_stone_sale_requires_a_valid_image_and_matching_fence() {
        let capture = capture_fixture(0, 1);
        let mut committed = committed_fixture(&capture, baseline_fixture());
        let (sender, receiver) = sync_channel(1);
        capture.relay(&sender, Some(fixture_image(false)), true).unwrap();
        let mut sale = save_event(&receiver);
        let reject = |_: u64, _: &[u8], _: &[u8]| -> io::Result<SaveOutcome> {
            panic!("invalid sale reached the store")
        };
        sale.peer.connection = ConnectionId(2);
        assert!(matches!(committed.commit_sale(&sale, reject), CommitResult::Skipped));
        sale.peer = capture.peer;
        sale.fence.revision += 1;
        assert!(matches!(committed.commit_sale(&sale, reject), CommitResult::Skipped));
        sale.fence = capture.fence.clone();
        sale.at = UNIX_EPOCH - Duration::from_secs(1);
        assert!(matches!(committed.commit_sale(&sale, reject), CommitResult::ImageError(_)));
        assert_eq!(committed.revision, TEST_REVISION);
    }

    #[test]
    fn unchanged_stone_sale_after_failed_checkpoint_writes_the_matched_cache() {
        let baseline = baseline_fixture();
        let capture = capture_fixture(0, 1);
        let (sender, receiver) = sync_channel(1);
        capture.relay(&sender, Some(fixture_image(true)), false).unwrap();
        let checkpoint = save_event(&receiver);
        capture.relay(&sender, Some(fixture_image(true)), true).unwrap();
        let sale = save_event(&receiver);
        for stale in [false, true] {
            let mut committed = committed_fixture(&capture, baseline.clone());
            assert!(matches!(
                committed.commit(&checkpoint, |_, _, _| Err(io::Error::other("no reply"))),
                CommitResult::StoreError(_)
            ));
            let cached = committed.cached.clone();
            assert_ne!(cached, baseline);
            let result = committed.commit_sale(&sale, |revision, original, snapshot| {
                assert_eq!(revision, TEST_REVISION);
                assert_eq!(original, &baseline);
                assert_eq!(snapshot, &cached);
                if stale {
                    Ok(SaveOutcome::Stale)
                } else {
                    Err(io::Error::other("seller save failed"))
                }
            });
            assert!(matches!(
                (stale, result),
                (true, CommitResult::Stale) | (false, CommitResult::StoreError(_))
            ));
            assert_eq!(committed.revision, TEST_REVISION);
            assert_eq!(committed.stored, baseline);
        }
    }

    #[test]
    fn queued_checkpoints_and_terminal_reverts_fit_the_two_seat_fifo_before_ack() {
        let baseline = baseline_fixture();
        let (sender, receiver) = sync_channel(lifecycle_capacity(2));
        let captures = [capture_fixture(0, 1), capture_fixture(1, 2)];
        for capture in &captures {
            relay_lifecycle(
                &sender,
                Lifecycle::Attached {
                    member: Member {
                        peer: capture.peer,
                        account: capture.fence.identity.account.clone(),
                        character: capture.fence.identity.character.clone(),
                        class: 1,
                        level: 1,
                    },
                    at: Instant::now(),
                    committed: Some(committed_fixture(capture, baseline.clone())),
                    verified_entitlements: None,
                },
            )
            .unwrap();
            capture
                .relay(&sender, Some(fixture_image(true)), false)
                .unwrap();
        }
        for capture in &captures {
            for _ in 0..16 {
                capture
                    .relay(&sender, Some(fixture_image(false)), false)
                    .unwrap();
            }
            // The live rows have reverted before the controller sees either image.
            capture
                .relay(&sender, Some(fixture_image(false)), true)
                .unwrap();
            relay_lifecycle(&sender, Lifecycle::Retired(capture.peer)).unwrap();
        }

        let mut committed = captures.each_ref().map(|capture| {
            let Lifecycle::Attached {
                member,
                committed: Some(mut committed),
                ..
            } = receiver.try_recv().unwrap()
            else {
                panic!("expected attachment before checkpoint");
            };
            assert_eq!(member.peer, capture.peer);
            let checkpoint = save_event(&receiver);
            assert!(checkpoint.checkpoint.is_some());
            assert!(matches!(
                committed.commit(&checkpoint, |revision, expected, updated| {
                    assert_eq!(revision, TEST_REVISION);
                    assert_eq!(expected, &baseline);
                    assert_eq!(&updated[0x38..0x3c], &[0x24, 0x80, 0, 0]);
                    Ok(SaveOutcome::Stored(revision + 1))
                }),
                CommitResult::Stored(18)
            ));
            committed
        });

        for (capture, state) in captures.iter().zip(&mut committed) {
            let terminal = save_event(&receiver);
            assert!(terminal.checkpoint.is_none());
            let acknowledged = state.stored.clone();
            assert!(matches!(
                state.commit(&terminal, |revision, expected, updated| {
                    assert_eq!(revision, TEST_REVISION + 1);
                    assert_eq!(expected, &acknowledged);
                    assert_eq!(&updated[0x38..0x78], &baseline[0x38..0x78]);
                    Ok(SaveOutcome::Stored(revision + 1))
                }),
                CommitResult::Stored(19)
            ));
            assert!(
                matches!(receiver.try_recv().unwrap(), Lifecycle::Retired(peer) if peer == capture.peer)
            );
        }
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn checkpoint_permit_covers_processing_and_releases_on_mailbox_errors() {
        let capture = capture_fixture(0, 1);
        let (sender, receiver) = sync_channel(1);
        capture
            .relay(&sender, Some(fixture_image(true)), false)
            .unwrap();
        let checkpoint = save_event(&receiver);
        capture
            .relay(&sender, Some(fixture_image(true)), false)
            .unwrap();
        assert!(receiver.try_recv().is_err());
        drop(checkpoint);

        relay_lifecycle(&sender, Lifecycle::Retired(capture.peer)).unwrap();
        let full = capture
            .relay(&sender, Some(fixture_image(true)), false)
            .unwrap_err();
        assert_eq!(full.to_string(), "realm peer lifecycle queue exhausted");
        receiver.try_recv().unwrap();
        capture
            .relay(&sender, Some(fixture_image(true)), false)
            .unwrap();
        drop(save_event(&receiver));
        drop(receiver);
        let disconnected = capture
            .relay(&sender, Some(fixture_image(true)), false)
            .unwrap_err();
        assert_eq!(
            disconnected.to_string(),
            "realm peer lifecycle queue disconnected"
        );
        assert!(!capture.checkpoint_pending.load(Ordering::Acquire));
    }

    #[test]
    fn death_save_persists_during_inflight_periodic_checkpoint() {
        let test_store = store::test_store::TestStore::start();
        let baseline = baseline_fixture();
        let capture = capture_fixture(0, 1);
        let account = capture.fence.identity.account.as_bytes();
        let character = capture.fence.identity.character.as_bytes();
        let save_key = format!("realmd:char:{}:{}", capture.fence.identity.account, capture.fence.identity.character);
        let version_key = format!("realmd:charver:{}/{}", capture.fence.identity.account, capture.fence.identity.character);
        let initial_rev = TEST_REVISION.to_string();

        let mut control = Control {
            store: Store::new(test_store.address()),
            ..offline_control()
        };
        control
            .store
            .command(&[b"SET", save_key.as_bytes(), &baseline], |reader| {
                let mut line = String::new();
                reader.read_line(&mut line)?;
                assert_eq!(line, "+OK\r\n");
                Ok(())
            })
            .unwrap();
        control
            .store
            .command(&[b"SET", version_key.as_bytes(), initial_rev.as_bytes()], |reader| {
                let mut line = String::new();
                reader.read_line(&mut line)?;
                assert_eq!(line, "+OK\r\n");
                Ok(())
            })
            .unwrap();

        let mut bank = SeatBank::new(1);
        bank.slots[0] = Seat::Attached {
            fence: capture.fence.clone(),
            connection: capture.peer.connection,
            terminal_save_seen: false,
        };
        let bank = Mutex::new(bank);
        let (sender, lifecycle) = sync_channel(lifecycle_capacity(1));
        let seats = ControlSeats {
            bank: &bank,
            lifecycle: &lifecycle,
            promotion: None,
        };
        let mut game = HostedGame::new(41001, 0);
        game.committed[0] = Some(committed_fixture(&capture, baseline.clone()));

        // Start a periodic checkpoint so `checkpoint_pending` is held in flight.
        capture
            .relay(&sender, Some(fixture_image(true)), false)
            .unwrap();
        assert!(capture.checkpoint_pending.load(Ordering::Acquire));

        // A second periodic checkpoint is dropped while the first is in flight.
        let mut dropped_periodic = [0u8; 64];
        dropped_periodic[..4].copy_from_slice(&[0x11, 0x22, 0, 0]);
        capture
            .relay(&sender, Some(RealmSaveImage::from_fixture_records(dropped_periodic)), false)
            .unwrap();

        // A Hardcore death save arriving while `checkpoint_pending == true` must
        // bypass the periodic drop gate and queue immediately on its own permit.
        let mut death_records = [0u8; 64];
        death_records[..4].copy_from_slice(&[0xde, 0xad, 0, 0]);
        assert!(
            capture
                .relay_death(&sender, RealmSaveImage::from_fixture_records(death_records))
                .unwrap()
                .is_none()
        );
        assert!(capture.checkpoint_pending.load(Ordering::Acquire));
        assert!(capture.death_pending.load(Ordering::Acquire));

        // A second death save while the first death save is still queued is
        // deferred back to the caller rather than dropped or overflowing the channel.
        let mut follow_up_death = [0u8; 64];
        follow_up_death[..4].copy_from_slice(&[0xde, 0xaf, 0, 0]);
        let deferred = capture
            .relay_death(&sender, RealmSaveImage::from_fixture_records(follow_up_death))
            .unwrap()
            .expect("second in-flight death save should be deferred, not dropped");

        // Draining processes the periodic checkpoint (rev 17 -> 18) and then the
        // death save (rev 18 -> 19) in strict order against the store fence.
        game.drain_lifecycle(&mut control, &seats).unwrap();
        assert!(!capture.checkpoint_pending.load(Ordering::Acquire));
        assert!(!capture.death_pending.load(Ordering::Acquire));

        let loaded = control
            .store
            .load_character(account, character)
            .unwrap()
            .expect("saved character in test store");
        assert_eq!(loaded.version, TEST_REVISION + 2);
        assert_eq!(&loaded.bytes[0x38..0x3c], &[0xde, 0xad, 0, 0]);

        // Once the first death save completes, the deferred death save flushes cleanly
        // (rev 19 -> 20), and the seat still accepts a subsequent terminal save.
        assert!(capture.relay_death(&sender, deferred).unwrap().is_none());
        game.drain_lifecycle(&mut control, &seats).unwrap();
        let loaded = control
            .store
            .load_character(account, character)
            .unwrap()
            .expect("updated character in test store");
        assert_eq!(loaded.version, TEST_REVISION + 3);
        assert_eq!(&loaded.bytes[0x38..0x3c], &[0xde, 0xaf, 0, 0]);
        assert!(seats.current().unwrap().accept_save(capture.peer, &capture.fence, true));
    }

    #[test]
    fn failed_deliveries_cache_the_save_and_keep_the_old_fence() {
        // Cache the checksum before the write and the image afterward, even on
        // a stale reply or a missing response. The next changed save still uses
        // the last confirmed revision.
        for stale in [true, false] {
            let baseline = baseline_fixture();
            let capture = capture_fixture(0, 1);
            let replacement = capture_fixture(0, 2);
            let (sender, receiver) = sync_channel(lifecycle_capacity(2));
            let mut committed = committed_fixture(&capture, baseline.clone());
            let mut current = committed_fixture(&replacement, baseline.clone());

            capture
                .relay(&sender, Some(fixture_image(false)), false)
                .unwrap();
            assert!(matches!(
                committed.commit(&save_event(&receiver), |_, _, _| panic!(
                    "clean image tried CAS"
                )),
                CommitResult::Skipped
            ));
            capture
                .relay(&sender, Some(fixture_image(true)), false)
                .unwrap();
            capture
                .relay(&sender, Some(fixture_image(true)), true)
                .unwrap();
            let checkpoint = save_event(&receiver);
            assert!(matches!(
                current.commit(&checkpoint, |_, _, _| panic!("old generation tried CAS")),
                CommitResult::Skipped
            ));
            let mut delivered = None;
            let failure = committed.commit(&checkpoint, |revision, expected, updated| {
                assert_eq!(revision, TEST_REVISION);
                assert_eq!(expected, &baseline);
                delivered = Some(updated.to_vec());
                if stale {
                    Ok(SaveOutcome::Stale)
                } else {
                    Err(io::Error::other("store did not answer"))
                }
            });
            assert!(if stale {
                matches!(failure, CommitResult::Stale)
            } else {
                matches!(failure, CommitResult::StoreError(_))
            });
            let delivered = delivered.unwrap();
            assert_eq!(committed.revision, TEST_REVISION);
            assert_eq!(committed.stored, baseline);
            assert_eq!(committed.cached, delivered);

            // The same save is unchanged against the cached copy: no second delivery.
            let terminal = save_event(&receiver);
            assert!(matches!(
                committed.commit(&terminal, |_, _, _| panic!("cached save tried CAS")),
                CommitResult::Skipped
            ));
            // A changed save goes to the realm again at the old fence.
            let mut records = [0; 64];
            records[..4].copy_from_slice(&[0x28, 0, 0, 0]);
            let mut changed = checkpoint;
            changed.image = RealmSaveImage::from_fixture_records(records);
            assert!(matches!(
                committed.commit(&changed, |revision, expected, updated| {
                    assert_eq!(revision, TEST_REVISION);
                    assert_eq!(expected, &baseline);
                    assert_eq!(&updated[0x38..0x3c], &[0x28, 0, 0, 0]);
                    Ok(SaveOutcome::Stored(revision + 1))
                }),
                CommitResult::Stored(18)
            ));
            assert_eq!(committed.stored, committed.cached);

            replacement
                .relay(&sender, Some(fixture_image(true)), true)
                .unwrap();
            assert!(matches!(
                current.commit(&save_event(&receiver), |revision, expected, _| {
                    assert_eq!(expected, &baseline);
                    Ok(SaveOutcome::Stored(revision + 1))
                }),
                CommitResult::Stored(18)
            ));
        }
    }

    fn offline_control() -> Control {
        Control {
            shared_stash: false,
            store: Store::new(SocketAddr::from(([127, 0, 0, 1], 0))),
            gsid: 1,
            heartbeat: GsRecord {
                ip: [127, 0, 0, 1],
                game_port: 4000,
                maxgame: 1,
                live: 0,
                full: 0,
                labels: Vec::new(),
            },
            event_sequence: 0,
            write_saves: true,
            catalogue: None,
            exit_events: None,
            live_world: None,
            live_create: None,
        }
    }

    #[test]
    fn unchanged_or_replaced_departure_skips_the_dirty_survivor_after_a_pending_save() {
        let departing = capture_fixture(0, 1);
        let survivor = capture_fixture(1, 2);
        let mut bank = SeatBank::new(2);
        let mut game = HostedGame::new(41001, 0);
        for (index, capture) in [&departing, &survivor].into_iter().enumerate() {
            bank.slots[index] = Seat::Attached {
                fence: capture.fence.clone(),
                connection: capture.peer.connection,
                terminal_save_seen: false,
            };
            game.committed[index] = Some(committed_fixture(capture, baseline_fixture()));
        }
        let bank = Mutex::new(bank);
        let (sender, lifecycle) = sync_channel(lifecycle_capacity(2));
        let seats = ControlSeats { bank: &bank, lifecycle: &lifecycle, promotion: None };
        let mut control = offline_control();
        departing.relay(&sender, Some(fixture_image(true)), false).unwrap();
        let cleanup = |capture: &CaptureSaves, changed| {
            Lifecycle::Cleanup(
                capture.capture(fixture_image(changed), None),
                vec![survivor.capture(fixture_image(true), None)],
            )
        };
        relay_lifecycle(&sender, cleanup(&capture_fixture(0, 3), false)).unwrap();
        relay_lifecycle(&sender, cleanup(&departing, true)).unwrap();

        // The earlier checkpoint reached the callback but its reply was lost.
        // The terminal image now matches that cache, even at the original fence.
        let checkpoint = save_event(&lifecycle);
        let result = game.committed[0].as_mut().unwrap().commit(&checkpoint, |_, _, _| {
            Err(io::Error::other("lost reply"))
        });
        assert!(result.delivered());
        drop(checkpoint);
        game.drain_lifecycle(&mut control, &seats).unwrap();
        let mut bank = seats.current().unwrap();
        assert!(!bank.accept_save(departing.peer, &departing.fence, true));
        assert!(bank.accept_save(survivor.peer, &survivor.fence, true));
        assert_eq!(game.committed[1].as_ref().unwrap().cached, baseline_fixture());
    }

    #[test]
    fn final_drain_retires_unannounced_seat_after_lifecycle_delivery_failure() {
        let capture = capture_fixture(0, 1);
        let mut bank = SeatBank::new(2);
        bank.slots[0] = Seat::Attached {
            fence: capture.fence.clone(),
            connection: capture.peer.connection,
            terminal_save_seen: false,
        };
        let bank = Mutex::new(bank);
        let (sender, lifecycle) = sync_channel(lifecycle_capacity(2));
        drop(sender);
        let seats = ControlSeats {
            bank: &bank,
            lifecycle: &lifecycle,
            promotion: None,
        };
        let mut game = HostedGame::new(41001, 0);
        let mut control = offline_control();
        game.finish_membership(&mut control, &seats).unwrap();
        assert!(seats.current().unwrap().attached_peers().is_empty());
        assert!(seats.current().unwrap().closed);
    }

    #[test]
    fn unvouched_frame_window_counts_from_create_and_closes_after_1500_frames() {
        let now = Instant::now();
        for capacity in [1, 2] {
            let mut bank = SeatBank::<Probe>::new(capacity);
            let window = Arc::clone(&bank.initial_frame_window);
            let mut clock = InitialFrameClock::default();
            let before_create = 1 + 10 * FRAME_MILLIS;
            for step in 0..=10 {
                assert!(window.poll(&mut clock, || 1 + step * FRAME_MILLIS));
            }
            assert_eq!(clock.frame, 0);
            bank.record_create();
            assert!(!bank.expire(now));
            for frame in 1..=1500 {
                assert!(window.poll(&mut clock, || before_create + frame * FRAME_MILLIS));
            }
            assert_eq!(clock.frame, 1500);
            assert!(!bank.expire(now));
            assert!(!window.poll(&mut clock, || before_create + 1501 * FRAME_MILLIS));
            assert_eq!(clock.frame, 1501);
            assert!(bank.expire(now));
        }
    }

    #[test]
    fn unvouched_frame_window_excludes_frame_7500() {
        for (frame, due) in [(7499, true), (7500, false)] {
            let mut clock = InitialFrameClock {
                frame: frame - 1,
                ..InitialFrameClock::default()
            };
            assert!(!clock.tick(1, true));
            assert_eq!(clock.tick(41, true), due);
            assert_eq!(clock.frame, frame);
        }
    }

    #[test]
    fn retained_frames_respect_the_independent_wrapping_dispatch_interval() {
        let mut clock = InitialFrameClock {
            frame: 1499,
            ..InitialFrameClock::default()
        };
        assert!(!clock.tick(100, true));
        assert!(!clock.tick(1000, true));
        assert_eq!(clock.frame, 1500);
        assert!(!clock.tick(1000, true));
        assert_eq!(clock.frame, 1501);
        assert!(!clock.tick(1039, true));
        assert!(clock.tick(1040, true));
        assert_eq!(clock.frame, 1502);

        let mut after_wrap = InitialFrameClock {
            frame: 1500,
            last_dispatch: u32::MAX - 19,
            ..InitialFrameClock::default()
        };
        assert!(!after_wrap.tick(1, true));
        assert!(after_wrap.tick(41, true));
    }

    #[test]
    fn the_frame_clock_stays_gated_when_the_masked_sample_rolls_over() {
        let mut clock = InitialFrameClock {
            frame: 1500,
            ..InitialFrameClock::default()
        };
        let rollover = 0x8000_0000;
        assert!(!clock.tick(rollover - 101, true));
        assert!(!clock.tick(rollover, true));
        assert!(!clock.tick(rollover + FRAME_MILLIS, true));
        assert_eq!(clock.frame, 1500);
    }

    #[test]
    fn a_frame_edge_does_not_need_the_seat_lock_and_refuses_a_prepared_offer() {
        let now = Instant::now();
        let join = fixture_join();
        for capacity in [1, 2] {
            let bank = Mutex::new(SeatBank::<Probe>::new(capacity));
            let mut bank = bank.lock().unwrap();
            let window = Arc::clone(&bank.initial_frame_window);
            bank.record_create();
            assert!(!bank.expire(now));
            let slot = bank.plan_offer(&join, now).unwrap();
            let mut clock = InitialFrameClock {
                frame: 1500,
                ..InitialFrameClock::default()
            };
            assert!(window.poll(&mut clock, || 1));
            assert!(!window.poll(&mut clock, || 41));
            assert!(window.is_due());
            assert!(
                !bank
                    .publish_offer(slot, now, None, |_| panic!(
                        "frame-expired offer must not ACK"
                    ))
                    .unwrap()
            );
            assert!(bank.closed);
            assert!(bank.plan_offer(&join, now).is_none());
        }
    }

    #[test]
    fn shared_announced_frames_use_create_age_and_discard_empty_checkpoints() {
        let abandoned = InitialFrameWindow::default();
        abandoned.finish();
        let mut frames = AnnouncedRealmFrames::default();
        frames.begin(&abandoned);
        frames.finish(&abandoned, 40);
        assert!(!abandoned.is_published());
        assert_eq!(frames.age, None);

        let mut bank = SeatBank::new(2);
        let window = Arc::clone(&bank.initial_frame_window);
        let mut gate = TickGate::default();
        let mut now = 1;
        assert!(!gate.poll(now));
        now += FRAME_MILLIS;
        assert!(gate.poll(now));
        frames.begin(&window);
        // A CREATE after frame start cannot consume the current frame or its dispatch.
        bank.record_create();
        frames.finish(&window, now);
        assert_eq!(frames.age, None);
        assert_eq!(frames.last_vacancy_dispatch, 0);

        let cadence = multi_peer::PERIODIC_SAVE_FRAMES;
        let cold_frames = 80;
        for age in 1..=3 * cadence + 1 {
            now += FRAME_MILLIS;
            assert!(gate.poll(now));
            frames.begin(&window);
            assert_eq!(frames.age, Some(age));
            assert_eq!(frames.checkpoint, age.is_multiple_of(cadence));
            if age == cold_frames {
                let join = fixture_join();
                let at = Instant::now();
                let slot = bank.plan_offer(&join, at).unwrap();
                assert!(
                    bank.publish_offer(slot, at, None, |seat| {
                        seat.publish(
                            &join,
                            ticket(&join),
                            Probe,
                            loaded_save(),
                            || at,
                            || Ok(true),
                        )
                    })
                    .unwrap()
                );
                assert!(window.is_published());
                assert!(!window.is_armed());
            }
            if age == cadence {
                assert_eq!(age - cold_frames, 8112);
                assert!(frames.take_checkpoint(false));
                assert!(!frames.take_checkpoint(false));
            }
            if age == 3 * cadence {
                assert!(frames.take_checkpoint(true));
                assert!(!frames.take_checkpoint(false));
            }
            frames.finish(&window, now);
            assert!(!frames.take_checkpoint(false));
        }
    }

    #[test]
    fn shared_announced_vacancy_uses_accepted_age_and_wrapping_dispatch_time() {
        for (age, elapsed, due) in [
            (1500, 40, false),
            (1501, 39, false),
            (1501, 40, true),
            (7499, 40, true),
            (7500, 40, false),
        ] {
            let window = InitialFrameWindow::default();
            window.arm();
            let stamp = u32::MAX - 19;
            let mut frames = AnnouncedRealmFrames {
                age: Some(age - 1),
                last_vacancy_dispatch: stamp,
                ..AnnouncedRealmFrames::default()
            };
            frames.begin(&window);
            let now = stamp.wrapping_add(elapsed);
            frames.finish(&window, now);
            assert_eq!(window.is_due(), due, "age {age}, elapsed {elapsed}");
            assert_eq!(
                frames.last_vacancy_dispatch,
                if elapsed == 40 { now } else { stamp }
            );
        }
    }

    #[test]
    fn scalar_realm_frame_clock_preserves_vacancy_dispatch_cutoff() {
        let window = InitialFrameWindow::default();
        let stamp = u32::MAX - 19;
        let mut scalar = SingleRealmFrameWindow {
            window: &window,
            last_dispatch: stamp,
            vacancy: EmptyGameAge::default(),
        };
        assert!(!scalar.is_published());

        window.arm();
        assert!(scalar.is_published());
        scalar.finish_vacancy_frame(1501, stamp.wrapping_add(39));
        assert_eq!(scalar.last_dispatch, stamp);
        assert!(!window.is_due());

        let dispatched = stamp.wrapping_add(40);
        scalar.finish_vacancy_frame(1501, dispatched);
        assert_eq!(scalar.last_dispatch, dispatched);
        assert!(window.is_due());

        window.finish();
        assert!(scalar.is_published());
        scalar.finish_vacancy_frame(1502, dispatched + 40);
        assert_eq!(scalar.last_dispatch, dispatched);
        assert!(!window.is_due());
    }

    #[test]
    fn frame_edge_during_ack_allows_the_handoff_only_if_ack_succeeds() {
        let now = Instant::now();
        let join = fixture_join();
        for capacity in [1, 2] {
            for acknowledged in [false, true] {
                let mut bank = SeatBank::new(capacity);
                let window = Arc::clone(&bank.initial_frame_window);
                bank.record_create();
                let slot = bank.plan_offer(&join, now).unwrap();
                let mut scalar = SingleRealmFrameWindow {
                    window: &window,
                    last_dispatch: 0,
                    vacancy: EmptyGameAge::default(),
                };
                let mut announced = AnnouncedRealmFrames {
                    age: Some(1500),
                    ..AnnouncedRealmFrames::default()
                };
                let result = bank.publish_offer(slot, now, None, |seat| {
                    seat.publish(
                        &join,
                        ticket(&join),
                        Probe,
                        loaded_save(),
                        || now,
                        || {
                            if capacity == 1 {
                                scalar.finish_vacancy_frame(1501, 41);
                            } else {
                                announced.begin(&window);
                                announced.finish(&window, 41);
                            }
                            assert!(window.is_due());
                            if acknowledged {
                                Ok(true)
                            } else {
                                Err(io::Error::other("test ACK failed"))
                            }
                        },
                    )
                });
                if acknowledged {
                    assert!(result.unwrap());
                    assert!(!window.is_due());
                    assert!(window.is_published());
                    assert!(!bank.expire(now));
                    assert!(
                        bank.attach(slot.index, ConnectionId(1), &logon(0), now)
                            .is_some()
                    );
                    assert!(!bank.expire(now + Duration::from_secs(301)));
                } else {
                    assert_eq!(result.unwrap_err().to_string(), "test ACK failed");
                    assert!(bank.expire(now));
                }
            }
        }
    }

    #[test]
    fn finished_frame_clock_cannot_publish_a_late_edge() {
        let window = InitialFrameWindow::default();
        let mut clock = InitialFrameClock {
            frame: 1500,
            ..InitialFrameClock::default()
        };
        window.arm();
        assert!(window.poll(&mut clock, || 1));
        assert!(!window.poll(&mut clock, || {
            window.finish();
            41
        }));
        assert!(!window.is_due());
        assert!(!window.poll(&mut clock, || panic!("finished clock must not sample")));
    }

    #[test]
    fn unvouched_create_expires_after_the_first_empty_scan_and_strict_millisecond_edge() {
        let started = Instant::now();
        let late = started + Duration::from_secs(600);
        let first_scan = u32::MAX - 99;
        for capacity in [1, 2] {
            // Each edge gets its own generation so both samples satisfy the scan gate.
            for (elapsed, due) in [(300_000, false), (300_001, true)] {
                let mut bank = SeatBank::<Probe>::new(capacity);
                let window = Arc::clone(&bank.initial_frame_window);
                let mut scalar = SingleRealmFrameWindow {
                    window: &window,
                    last_dispatch: 0,
                    vacancy: EmptyGameAge::default(),
                };
                let mut shared = AnnouncedRealmFrames {
                    age: Some(7499),
                    ..AnnouncedRealmFrames::default()
                };
                let mut scan = |now| {
                    if capacity == 1 {
                        scalar.finish_vacancy_frame(7500, now);
                    } else {
                        shared.begin(&window);
                        shared.finish(&window, now);
                    }
                };
                assert!(!bank.expire(started));
                bank.record_create();
                assert!(!bank.expire(late));
                scan(first_scan);
                assert!(!bank.expire(late));
                scan(first_scan.wrapping_add(elapsed));
                assert_eq!(bank.expire(late), due);
                assert_eq!(bank.plan_offer(&fixture_join(), late).is_none(), due);
            }
        }
    }

    #[test]
    fn a_wrapped_zero_scan_leaves_the_vacancy_anchor_unset() {
        let window = InitialFrameWindow::default();
        window.arm();
        let mut last_dispatch = u32::MAX - 39;
        let mut vacancy = EmptyGameAge::default();
        window.dispatch_vacancy(7500, 0, &mut last_dispatch, &mut vacancy);
        assert_eq!(last_dispatch, 0);
        assert_eq!(vacancy.since_tick, 0);
        window.dispatch_vacancy(7501, 39, &mut last_dispatch, &mut vacancy);
        assert_eq!(vacancy.since_tick, 0);
        window.dispatch_vacancy(7501, 40, &mut last_dispatch, &mut vacancy);
        assert_eq!(vacancy.since_tick, 40);
        window.dispatch_vacancy(7502, 300_001, &mut last_dispatch, &mut vacancy);
        assert!(!window.is_due());
        window.dispatch_vacancy(7503, 300_041, &mut last_dispatch, &mut vacancy);
        assert!(window.is_due());
    }

    #[test]
    fn failed_offer_does_not_disarm_create_expiry_or_let_a_prepared_offer_revive_it() {
        let first_scan = Instant::now();
        let edge = first_scan + Duration::from_secs(300);
        let join = fixture_join();
        for capacity in [1, 2] {
            let mut bank = SeatBank::new(capacity);
            let window = Arc::clone(&bank.initial_frame_window);
            bank.record_create();
            let mut last_dispatch = 0;
            let mut vacancy = EmptyGameAge::default();
            window.dispatch_vacancy(7500, 40, &mut last_dispatch, &mut vacancy);
            assert!(!bank.expire(first_scan));
            let slot = bank.plan_offer(&join, first_scan).unwrap();
            let no_offer = first_scan + Duration::from_secs(150);
            assert!(
                !bank
                    .publish_offer(slot, no_offer, None, |_| Ok(false))
                    .unwrap()
            );
            let error = bank
                .publish_offer(slot, edge, None, |seat| {
                    seat.publish(
                        &join,
                        ticket(&join),
                        Probe,
                        loaded_save(),
                        || edge,
                        || Err(io::Error::other("test ACK failed")),
                    )
                })
                .unwrap_err();
            assert_eq!(error.to_string(), "test ACK failed");
            assert!(matches!(bank.slots[slot.index], Seat::Unissued));

            let late = edge + Duration::from_millis(1);
            window.dispatch_vacancy(7501, 300_041, &mut last_dispatch, &mut vacancy);
            assert!(
                !bank
                    .publish_offer(slot, late, None, |_| panic!(
                        "expired offer must not acknowledge"
                    ))
                    .unwrap()
            );
            assert!(bank.closed);
            assert!(bank.plan_offer(&join, late).is_none());
        }
    }

    #[test]
    fn acknowledged_first_offer_hands_off_to_the_grant_and_attachment_deadlines() {
        let first_scan = Instant::now();
        let edge = first_scan + Duration::from_secs(300);
        let acknowledged = edge + Duration::from_millis(10);
        let grant_expiry = acknowledged + Duration::from_secs(60);
        let join = fixture_join();
        for capacity in [1, 2] {
            for attach in [false, true] {
                let mut bank = SeatBank::new(capacity);
                bank.record_create();
                assert!(!bank.expire(first_scan));
                let slot = bank.plan_offer(&join, edge).unwrap();
                let clock = Cell::new(edge);
                assert!(
                    bank.publish_offer(slot, edge, None, |seat| {
                        seat.publish(
                            &join,
                            ticket(&join),
                            Probe,
                            loaded_save(),
                            || clock.get(),
                            || {
                                clock.set(acknowledged);
                                Ok(true)
                            },
                        )
                    })
                    .unwrap()
                );
                assert!(!bank.expire(acknowledged));
                let before_grant_expiry = grant_expiry - Duration::from_millis(1);
                assert!(!bank.expire(before_grant_expiry));
                if attach {
                    assert!(
                        bank.attach(slot.index, ConnectionId(1), &logon(0), before_grant_expiry)
                            .is_some()
                    );
                }
                assert_eq!(bank.expire(grant_expiry), !attach);
            }
        }
    }

    #[test]
    fn rejects_unvouched_logon_and_claims_valid_vouch_once_before_expiry() {
        let now = Instant::now();
        let mut seat = Seat::Unissued;
        let request = logon(0);
        assert!(seat.claim(&request, now).is_none());

        let deadline = now + VOUCH_LIFETIME;
        assert!(grant(&mut seat, &fixture_join(), now));
        assert!(seat.claim(&logon(1), now).is_none());
        assert!(
            seat.claim(&request, deadline - Duration::from_millis(1))
                .is_some()
        );
        assert!(seat.claim(&request, now).is_none());
        assert!(!seat.expire(deadline));

        seat = Seat::Unissued;
        assert!(grant(&mut seat, &fixture_join(), now));
        assert!(!seat.expire(deadline - Duration::from_millis(1)));
        assert!(seat.claim(&request, deadline).is_none());
        assert!(!grant(&mut seat, &fixture_join(), deadline));
        assert!(seat.expire(deadline));
        assert!(!seat.expire(deadline));
    }

    #[test]
    fn only_an_acknowledged_repeat_for_the_same_pending_identity_refreshes_expiry() {
        let now = Instant::now();
        let mut seat = Seat::Unissued;
        let join = fixture_join();
        assert!(grant(&mut seat, &join, now));

        let refresh_at = now + Duration::from_secs(30);
        for other in [
            Join {
                account: "probeaccount".into(),
                ..fixture_join()
            },
            Join {
                character: "realmprobe".into(),
                ..fixture_join()
            },
        ] {
            assert!(!seat.allows(&other, refresh_at));
        }

        let error = seat
            .publish(
                &join,
                ticket(&join),
                Probe,
                loaded_save(),
                || refresh_at,
                || Err(io::Error::other("test ACK failed")),
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "test ACK failed");
        let initial_expiry = now + VOUCH_LIFETIME;
        assert!(seat.allows(&join, initial_expiry - Duration::from_millis(1)));
        assert!(!seat.allows(&join, initial_expiry));

        let clock = Cell::new(refresh_at);
        let ack_at = refresh_at + Duration::from_millis(1);
        assert!(
            seat.publish(
                &join,
                ticket(&join),
                Probe,
                loaded_save(),
                || clock.get(),
                || {
                    clock.set(ack_at);
                    Ok(true)
                },
            )
            .unwrap()
        );
        let refreshed_expiry = ack_at + VOUCH_LIFETIME;
        assert!(seat.allows(&join, refreshed_expiry - Duration::from_millis(1)));
        assert!(!seat.allows(&join, refreshed_expiry));
    }

    #[test]
    fn a_logon_during_save_preparation_prevents_a_second_ack() {
        let now = Instant::now();
        let mut seat = Seat::Unissued;
        let join = fixture_join();
        assert!(grant(&mut seat, &join, now));
        assert!(seat.allows(&join, now));
        assert!(seat.claim(&logon(0), now).is_some());
        let refreshed = seat
            .publish(
                &join,
                ticket(&join),
                Probe,
                loaded_save(),
                || now,
                || panic!("a consumed seat cannot send a successful ACK"),
            )
            .unwrap();
        assert!(!refreshed);
    }

    #[test]
    fn retirement_before_ack_does_not_install_a_pending_grant() {
        let promotion = PromotionGate::default();
        promotion.seal();
        let mut seat = Seat::Unissued;
        let join = fixture_join();
        let now = Instant::now();
        assert!(
            !seat
                .publish(
                    &join,
                    ticket(&join),
                    Probe,
                    loaded_save(),
                    || now,
                    || Ok(promotion.begin_ack()),
                )
                .unwrap()
        );
        assert!(matches!(seat, Seat::Unissued));
    }

    struct SerialAdmissionFixture {
        game_id: u16,
        bank: Mutex<SeatBank<Admission>>,
        promotion: PromotionGate,
        window: Arc<InitialFrameWindow>,
        lifecycle: SyncSender<Lifecycle>,
        events: Receiver<Lifecycle>,
        stop: StopHandle,
    }

    impl SerialAdmissionFixture {
        fn new(game_id: u16) -> Self {
            let mut bank = SeatBank::new(2);
            bank.record_create();
            let window = Arc::clone(&bank.initial_frame_window);
            let (lifecycle, events) = sync_channel(lifecycle_capacity(2));
            Self {
                game_id,
                bank: Mutex::new(bank),
                promotion: PromotionGate::default(),
                window,
                lifecycle,
                events,
                stop: StopHandle::default(),
            }
        }

        fn application(&self) -> RealmApplication<'_> {
            RealmApplication {
                bank: &self.bank,
                promotion: &self.promotion,
                game_id: self.game_id,
                game_edition: PRELOADED_EDITION,
                catalogue: None,
                attached: [const { None }; MAX_REALM_SEATS],
                next_unit_id: Arc::new(AtomicU32::new(1)),
                lifecycle: self.lifecycle.clone(),
                stop: &self.stop,
                window: &self.window,
                frames: AnnouncedRealmFrames::default(),
                live: None,
                soj: None,
            }
        }

        fn candidate(
            &self,
            character: &str,
            at: Instant,
            tables: &Tables,
        ) -> (Join, PreparedOffer, JoinGame) {
            let join = Join {
                game_id: self.game_id,
                token: self.game_id,
                account: format!("{character}Account"),
                character: character.into(),
                guild_tag: Vec::new(),
            };
            let mut bytes = baseline_fixture();
            bytes[20..20 + character.len()].copy_from_slice(character.as_bytes());
            bytes[36] = 0x20;
            bytes[43] = 1;
            let checksum = checksum(&bytes);
            bytes[12..16].copy_from_slice(&checksum.to_le_bytes());
            let (ticket, application) = Admission::from_realm_mode_save(
                bytes.clone(),
                self.game_id,
                character,
                true,
                false,
                0,
                false,
                3,
                tables,
            )
            .unwrap();
            let offer = PreparedOffer {
                slot: self.bank.lock().unwrap().plan_offer(&join, at).unwrap(),
                ticket,
                application,
                saved: LoadedSave {
                    revision: TEST_REVISION,
                    baseline: Some(bytes),
                },
            };
            let ClientMessage::JoinGame(logon) = ClientMessage::decode(
                &GameLogon {
                    game_hash: 0,
                    game_token: self.game_id,
                    character_class: 0,
                    locale: 0,
                    character_name: character,
                }
                .encode()
                .unwrap(),
            )
            .unwrap() else {
                panic!("expected an authored character logon");
            };
            (join, offer, logon)
        }

        fn admit(
            &self,
            app: &mut RealmApplication<'_>,
            character: &str,
            connection: ConnectionId,
            at: Instant,
            tables: &Tables,
        ) -> (Member, CommittedSave) {
            let (join, offer, logon) = self.candidate(character, at, tables);
            assert!(
                self.bank
                    .lock()
                    .unwrap()
                    .acknowledge_offer(offer, &join, || at, Some(&self.promotion), || Ok(()))
                    .unwrap()
            );
            let RealmClaim::Accepted(authorized) = app
                .claim_realm_at(connection, &logon, &SEAT_IDENTITIES[..2], None, || at)
                .unwrap()
            else {
                panic!("expected an authored admission");
            };
            let Lifecycle::Attached {
                member,
                at: attached_at,
                committed: Some(committed),
                ..
            } = self.events.try_recv().unwrap()
            else {
                panic!("expected one attachment with its saved revision");
            };
            assert_eq!(member.peer.connection, connection);
            assert_eq!(member.peer.identity, authorized.identity);
            assert_eq!(attached_at, at);
            (member, committed)
        }
    }

    fn serial_admission_tables() -> Tables {
        let directory = crate::preset_resources::fixtures::authored_character_archives();
        let mut archives = crate::data_source::DataSource::open_legacy(directory.path(), true).unwrap();
        Tables::Classic(PreparedCharacterTables::read(&mut archives).unwrap())
    }

    #[test]
    fn classic_realm_eof_forces_timeout_only_for_the_attached_connection() {
        let tables = serial_admission_tables();
        let fixture = SerialAdmissionFixture::new(41_001);
        let mut app = fixture.application();
        let (member, _) = fixture.admit(&mut app, "Seller", ConnectionId(1), Instant::now(), &tables);
        assert_eq!(app.live_eof_reason(member.peer), Some(0));
        let stale = Peer { connection: ConnectionId(2), ..member.peer };
        assert_eq!(app.live_eof_reason(stale), None);
    }

    #[test]
    fn pending_sale_receipts_only_gate_and_retire_their_own_connection() {
        let tables = serial_admission_tables();
        let fixture = SerialAdmissionFixture::new(41_001);
        let mut app = fixture.application();
        let now = Instant::now();
        let (seller, _) = fixture.admit(&mut app, "Seller", ConnectionId(1), now, &tables);
        let (other, _) = fixture.admit(&mut app, "Other", ConnectionId(2), now, &tables);
        let (receipt, waiting) = sync_channel(1);
        app.character_mut(seller.peer).unwrap().sale = Some(waiting);
        assert!(app.take_disconnect_requests().is_empty());
        assert_eq!(app.input_batch(seller.peer), multi_peer::InputBatch::Deferred);
        assert_eq!(app.input_batch(other.peer), multi_peer::InputBatch::Normal);
        receipt.try_send(()).unwrap();
        drop(receipt);
        assert!(app.take_disconnect_requests().is_empty());
        assert!(app.character(seller.peer).unwrap().saves.is_some());
        assert_eq!(app.input_batch(seller.peer), multi_peer::InputBatch::Normal);

        // A submission error or an ambiguous write closes the receipt channel.
        let (receipt, waiting) = sync_channel(1);
        app.character_mut(seller.peer).unwrap().sale = Some(waiting);
        drop(receipt);
        assert_eq!(app.take_disconnect_requests(), [(seller.peer, multi_peer::DISCONNECT_TIMED_OUT)]);
        assert!(app.take_disconnect_requests().is_empty());
        assert!(app.character(seller.peer).unwrap().saves.is_none());
        assert!(app.character(other.peer).unwrap().saves.is_some());
        assert!(!fixture.stop.is_requested());
    }

    #[test]
    fn serial_admission_seal_refuses_ack_and_allows_only_the_next_generation() {
        let tables = serial_admission_tables();
        let started = Instant::now();
        let at = started + Duration::from_millis(40);
        let fixture = SerialAdmissionFixture::new(41_001);
        let mut app = fixture.application();
        let (first, mut committed) =
            fixture.admit(&mut app, "FirstProbe", ConnectionId(1), started, &tables);
        let mut membership = Ledger::default();
        assert_eq!(membership.enter(first.clone(), started).unwrap().players, 1);
        let (join, offer, logon) = fixture.candidate("NextProbe", at, &tables);
        let bank = &fixture.bank;
        let promotion = &fixture.promotion;

        thread::scope(|scope| {
            let (checked_bank, bank_checked) = sync_channel(0);
            let (resume, resumed) = sync_channel(0);
            let worker = scope.spawn(move || {
                let sampled_bank = Cell::new(false);
                bank.lock().unwrap().acknowledge_offer(
                    offer,
                    &join,
                    || {
                        // The second sample is the seat check after bank expiry/ownership.
                        if sampled_bank.replace(true) {
                            checked_bank.send(()).unwrap();
                            resumed.recv_timeout(Duration::from_secs(5)).unwrap();
                        }
                        at
                    },
                    Some(promotion),
                    || panic!("a sealed generation must refuse ACK"),
                )
            });

            bank_checked.recv_timeout(Duration::from_secs(5)).unwrap();
            app.character(first.peer)
                .unwrap()
                .saves
                .as_ref()
                .unwrap()
                .relay(&fixture.lifecycle, Some(fixture_image(true)), true)
                .unwrap();
            app.retire(first.peer).unwrap();
            assert!(promotion.is_sealed());
            assert!(matches!(
                app.claim_realm_at(ConnectionId(2), &logon, &SEAT_IDENTITIES[..2], None, || at)
                    .unwrap(),
                RealmClaim::Rejected
            ));
            resume.send(()).unwrap();
            assert!(!worker.join().unwrap().unwrap());
        });

        {
            let mut bank = bank.lock().unwrap();
            assert!(!bank.closed);
            assert!(matches!(bank.slots[1], Seat::Unissued));
            let save = save_event(&fixture.events);
            assert_eq!(save.peer, first.peer);
            assert!(bank.accept_save(save.peer, &save.fence, true));
            assert!(!bank.accept_save(save.peer, &save.fence, true));
            assert!(matches!(
                committed.commit(&save, |revision, before, after| {
                    assert_eq!(revision, TEST_REVISION);
                    assert_ne!(before, after);
                    Ok(SaveOutcome::Stored(revision + 1))
                }),
                CommitResult::Stored(18)
            ));

            let Lifecycle::Retired(peer) = fixture.events.try_recv().unwrap() else {
                panic!("terminal save must precede retirement");
            };
            assert_eq!(peer, first.peer);
            bank.retire(peer).unwrap();
            let leave = membership.leave(peer).unwrap();
            assert!(matches!(leave.kind, wire::Membership::Leave));
            assert_eq!(leave.member.character, "FirstProbe");
            assert_eq!(leave.population_update(), Some(0));
            assert!(bank.closed);
        }
        assert!(fixture.events.try_recv().is_err());

        let replacement = SerialAdmissionFixture::new(fixture.game_id + 1);
        let mut successor = replacement.application();
        let (join, offer, next_logon) = replacement.candidate("NextProbe", at, &tables);
        assert!(
            replacement
                .bank
                .lock()
                .unwrap()
                .acknowledge_offer(offer, &join, || at, Some(&replacement.promotion), || Ok(()))
                .unwrap()
        );
        assert!(matches!(
            successor
                .claim_realm_at(ConnectionId(1), &logon, &SEAT_IDENTITIES[..2], None, || at)
                .unwrap(),
            RealmClaim::Rejected
        ));
        assert!(matches!(
            successor
                .claim_realm_at(ConnectionId(2), &next_logon, &SEAT_IDENTITIES[..2], None, || at)
                .unwrap(),
            RealmClaim::Accepted(_)
        ));
        assert!(fixture.promotion.is_sealed());
    }

    #[test]
    fn serial_admission_ack_can_finish_after_the_seal_but_claim_cannot() {
        let tables = serial_admission_tables();
        let started = Instant::now();
        let at = started + Duration::from_millis(40);
        let fixture = SerialAdmissionFixture::new(41_001);
        let mut app = fixture.application();
        let (first, _) = fixture.admit(&mut app, "FirstProbe", ConnectionId(1), started, &tables);
        let (join, offer, logon) = fixture.candidate("NextProbe", at, &tables);
        let bank = &fixture.bank;
        let promotion = &fixture.promotion;

        thread::scope(|scope| {
            let (began, ack_started) = sync_channel(0);
            let (resume, resumed) = sync_channel(0);
            let worker = scope.spawn(move || {
                bank.lock().unwrap().acknowledge_offer(
                    offer,
                    &join,
                    || at,
                    Some(promotion),
                    || {
                        began.send(()).unwrap();
                        resumed.recv_timeout(Duration::from_secs(5)).unwrap();
                        Ok(())
                    },
                )
            });

            ack_started.recv_timeout(Duration::from_secs(5)).unwrap();
            app.retire(first.peer).unwrap();
            assert!(promotion.is_sealed());
            resume.send(()).unwrap();
            assert!(worker.join().unwrap().unwrap());
        });

        assert!(!bank.lock().unwrap().closed);
        assert!(matches!(bank.lock().unwrap().slots[1], Seat::Pending(_)));
        assert!(matches!(
            app.claim_realm_at(ConnectionId(2), &logon, &SEAT_IDENTITIES[..2], None, || at)
                .unwrap(),
            RealmClaim::Rejected
        ));
        assert!(matches!(
            fixture.events.try_recv().unwrap(),
            Lifecycle::Retired(peer) if peer == first.peer
        ));
        assert!(fixture.events.try_recv().is_err());
    }

    #[test]
    fn serial_admission_previously_admitted_peer_keeps_the_generation_open() {
        let tables = serial_admission_tables();
        let started = Instant::now();
        let at = started + Duration::from_millis(40);
        let fixture = SerialAdmissionFixture::new(41_001);
        let mut app = fixture.application();
        let (first, _) = fixture.admit(&mut app, "FirstProbe", ConnectionId(1), started, &tables);
        let (second, _) = fixture.admit(&mut app, "NextProbe", ConnectionId(2), started, &tables);

        app.retire(first.peer).unwrap();
        assert!(!fixture.promotion.is_sealed());
        let Lifecycle::Retired(peer) = fixture.events.try_recv().unwrap() else {
            panic!("expected the first peer's retirement");
        };
        assert_eq!(peer, first.peer);
        {
            let mut bank = fixture.bank.lock().unwrap();
            bank.retire(peer).unwrap();
            assert!(!bank.closed);
            assert_eq!(bank.attached_peers(), [second.peer]);
        }
        let (readmitted, _) = fixture.admit(&mut app, "FirstProbe", ConnectionId(3), at, &tables);
        assert_eq!(readmitted.peer.identity, first.peer.identity);
        assert!(app.retire(first.peer).is_err());
        assert!(!fixture.promotion.is_sealed());
        assert!(app.character(second.peer).is_ok());
        assert!(app.character(readmitted.peer).is_ok());
    }

    #[test]
    fn terminal_save_requires_the_current_peer_identity_and_loaded_revision_once() {
        let now = Instant::now();
        let mut bank = SeatBank::new(2);
        let join = fixture_join();
        assert!(grant(&mut bank.slots[0], &join, now));
        let peer = Peer {
            identity: SEAT_IDENTITIES[0],
            connection: ConnectionId(3),
        };
        let fence = bank
            .attach(0, peer.connection, &logon(0), now)
            .unwrap()
            .fence;
        assert_eq!(fence.revision, TEST_REVISION);
        let mut different = fence.clone();
        different.revision += 1;
        assert!(!bank.accept_save(peer, &different, true));
        different = fence.clone();
        different.identity.account = "DifferentAccount".into();
        assert!(!bank.accept_save(peer, &different, true));
        different = fence.clone();
        different.identity.character = "realmprobe".into();
        assert!(!bank.accept_save(peer, &different, false));
        assert!(!bank.accept_save(
            Peer {
                connection: ConnectionId(2),
                ..peer
            },
            &fence,
            false,
        ));
        assert!(bank.accept_save(peer, &fence, false));
        assert!(bank.accept_save(peer, &fence, false));
        assert!(bank.accept_save(peer, &fence, true));
        assert!(!bank.accept_save(peer, &fence, true));
        assert!(!bank.accept_save(peer, &fence, false));
        bank.retire(peer).unwrap();
        assert!(!bank.accept_save(peer, &fence, false));
    }

    #[test]
    fn active_identity_blocks_collisions_and_pending_expiry_does_not_close_a_survivor() {
        let now = Instant::now();
        let mut bank = SeatBank::new(2);
        let first = fixture_join();
        let collision = Join {
            account: "OtherAccount".into(),
            character: "realmprobe".into(),
            ..fixture_join()
        };
        let later = Join {
            character: "LaterProbe".into(),
            ..fixture_join()
        };
        let first_slot = bank.plan_offer(&first, now).unwrap();
        assert!(grant(&mut bank.slots[first_slot.index], &first, now));
        assert!(bank.plan_offer(&collision, now).is_none());
        let refresh = bank.plan_offer(&first, now).unwrap();

        let peer = Peer {
            identity: SEAT_IDENTITIES[first_slot.index],
            connection: ConnectionId(3),
        };
        assert!(
            bank.attach(first_slot.index, peer.connection, &logon(0), now)
                .is_some()
        );
        assert!(!bank.can_publish(refresh));
        assert!(bank.plan_offer(&collision, now).is_none());
        assert!(
            bank.retire(Peer {
                connection: ConnectionId(2),
                ..peer
            })
            .is_err()
        );

        let later_slot = bank.plan_offer(&later, now).unwrap();
        assert!(grant(&mut bank.slots[later_slot.index], &later, now));
        let refresh_later = bank.plan_offer(&later, now).unwrap();
        let expiry = now + VOUCH_LIFETIME;
        let promotion = PromotionGate::default();
        assert!(
            !bank
                .publish_offer(refresh_later, expiry, Some(&promotion), |_| {
                    panic!("expired refresh must not acknowledge")
                })
                .unwrap()
        );
        assert!(promotion.begin_ack());
        assert!(bank.plan_offer(&later, expiry).is_some());
        assert!(grant(&mut bank.slots[later_slot.index], &later, expiry));

        bank.retire(peer).unwrap();
        assert!(bank.expire(expiry));
        assert!(bank.plan_offer(&later, expiry).is_none());
    }

    #[test]
    fn offer_preparation_cannot_extend_a_never_attached_game_after_its_last_grant_expires() {
        let now = Instant::now();
        let bank = Mutex::new(SeatBank::new(2));
        let promotion = PromotionGate::default();
        let mut bank = bank.lock().unwrap();
        bank.record_create();
        let first = fixture_join();
        let first_slot = bank.plan_offer(&first, now).unwrap();
        assert!(
            bank.publish_offer(first_slot, now, Some(&promotion), |seat| {
                Ok(grant(seat, &first, now))
            })
            .unwrap()
        );
        assert!(promotion.begin_ack());
        assert!(bank.initial_frame_window.is_published());
        assert!(!bank.initial_frame_window.is_armed());
        let later = Join {
            character: "LaterProbe".into(),
            ..fixture_join()
        };
        let prepared_slot = bank.plan_offer(&later, now).unwrap();
        assert!(bank.can_publish(prepared_slot));

        // Save preparation finished at the old grant's deadline, before maintenance.
        let cutoff = now + VOUCH_LIFETIME;
        assert!(
            !bank
                .publish_offer(prepared_slot, cutoff, Some(&promotion), |_| {
                    panic!("closed game's offer must not acknowledge")
                })
                .unwrap()
        );
        // The atomic close is visible while the bank is still held and before REFUSED.
        assert!(!promotion.begin_ack());
        assert!(!bank.can_publish(prepared_slot));
    }

    fn live_world_error(message: &str) -> io::Result<LiveWorld> {
        Err(io::Error::other(message.to_owned()))
    }

    /// JoinAct waits for a running build and reports a failed build.
    /// A builder that exits without returning a result fails the host.
    #[test]
    fn live_realm_parks_join_act_until_the_build_finished_and_reports_failures() {
        let guids = Arc::new(AtomicU32::new(1));
        let (built, building) = sync_channel(1);
        let mut live = LiveRealm::new(building);
        assert!(!live.ready().unwrap());
        assert!(!live.ready().unwrap());
        built.send(live_world_error("act generation failed")).unwrap();
        assert!(live.ready().unwrap());
        assert!(live.ready().unwrap());
        let error = live.install(&guids).map(|_| ()).unwrap_err();
        assert_eq!(error.to_string(), "act generation failed");

        let (built, building) = sync_channel::<io::Result<LiveWorld>>(1);
        let mut live = LiveRealm::new(building);
        drop(built);
        assert_eq!(
            live.ready().unwrap_err().to_string(),
            builder_ended().to_string()
        );
        let (built, building) = sync_channel::<io::Result<LiveWorld>>(1);
        let mut live = LiveRealm::new(building);
        drop(built);
        assert_eq!(
            live.install(&guids).map(|_| ()).unwrap_err().to_string(),
            builder_ended().to_string()
        );
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn live_cache_identity_checks_prepared_world_source() {
        let root = DataRoot::legacy(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
        // Legacy ignores the build policy, so both roots are usable with a single install.
        let other = root.clone().with_unverified_build(true);
        let settings = LiveGameSettings { expansion: true, difficulty: 0, ladder: false, edition: 3 };
        let data = crate::character::live_world::LiveData::load(&root, true, 0).unwrap();
        let prepared = LiveWorld::create_game(None, &other, true, 0, false, 1).unwrap();
        let (published, _publish) = sync_channel(1);
        let (create, created) = sync_channel(1);
        let (built, building) = sync_channel(1);
        create.send(settings).unwrap();
        build_world_for(data, None, &root, 1, settings, Some(prepared), false, published, created, built);
        let world = building.recv().unwrap().unwrap();
        assert!(world.built_for(&root, true, 0));
        assert!(!world.built_for(&other, true, 0));
    }

    /// Publication waits for the preloaded world. Matching expansion mode and
    /// difficulty reuse it with the requested ladder flag. Other settings trigger
    /// a rebuild. Closing before creation returns no world.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn live_world_builder_follows_the_create_request_settings() {
        let install = std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        let data_root = DataRoot::legacy(install);
        let seed = 0x1234_5678;
        let cases = [
            (Some(LiveGameSettings { expansion: true, difficulty: 0, ladder: true, edition: 3 }), Some((true, 0, true))),
            (Some(LiveGameSettings { expansion: true, difficulty: 1, ladder: false, edition: 3 }), Some((true, 1, false))),
            (None, None),
        ];
        for (settings, expected) in cases {
            let data = crate::character::live_world::LiveData::load(
                &data_root,
                PRELOADED_EXPANSION,
                PRELOADED_DIFFICULTY,
            )
            .unwrap();
            let (published, publish) = sync_channel::<()>(1);
            let (create, created) = sync_channel(1);
            let (built, building) = sync_channel(1);
            thread::scope(|scope| {
                spawn_live_world_builder(scope, data, data_root.clone(), seed, published, created, built)
                    .unwrap();
                // The sender drops after the preloaded build; nothing is ever sent on it.
                assert!(publish.recv().is_err());
                let mut live = LiveRealm::new(building);
                assert!(!live.ready().unwrap());
                match settings {
                    Some(settings) => create.send(settings).unwrap(),
                    None => drop(create),
                }
                let guids = Arc::new(AtomicU32::new(1));
                match expected {
                    Some(expected) => {
                        let world = live.install(&guids).unwrap();
                        assert_eq!(world.settings(), expected);
                    }
                    None => assert_eq!(
                        live.install(&guids).map(|_| ()).unwrap_err().to_string(),
                        builder_ended().to_string()
                    ),
                }
            });
        }
    }
}
