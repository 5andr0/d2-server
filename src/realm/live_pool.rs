//! Live-world realm games hosted side by side.
//!
//! Each game advances one 40 ms frame per pass on its own thread. Games share
//! immutable data tables and keep separate seeds, unit counters, timers and parties.
//!
//! The shared listener routes logons by game token. The control thread handles
//! realm requests, relays membership changes and saves, and closes each game
//! when its last player leaves or its first join times out.

use std::{
    collections::BTreeMap,
    ops::RangeInclusive,
    sync::mpsc::{Sender, channel},
    thread::{Scope, ScopedJoinHandle},
};

use crate::memory::{TrimClock, trim_in_background};
use crate::multi_peer::RealmLogon;

use super::*;

/// The most games one realm game server hosts at once.
pub const MAX_LIVE_GAME_SLOTS: usize = 64;

/// The game listener's logon routes, by game ID.
type LogonRoutes = Mutex<BTreeMap<u16, Sender<RealmLogon>>>;

/// What the control and a game's frame thread share for one game.
struct LiveGameShared {
    game_id: u16,
    bank: Mutex<SeatBank<Admission>>,
    window: Arc<InitialFrameWindow>,
    promotion: PromotionGate,
    stop: StopHandle,
}

struct LiveGame<'scope> {
    hosted: HostedGame,
    shared: Arc<LiveGameShared>,
    events: Receiver<Lifecycle>,
    worker: ScopedJoinHandle<'scope, io::Result<()>>,
    subscription: Option<soj::Subscription>,
}

struct LivePool<'scope, 'env> {
    scope: &'scope Scope<'scope, 'env>,
    games: Vec<Option<LiveGame<'scope>>>,
    routes: &'env LogonRoutes,
    ids: RangeInclusive<u16>,
    capacity: usize,
    compression: Compression,
    data_root: crate::data_source::DataRoot,
    forced_seed: u32,
    soj: Option<soj::Relay>,
    /// The next game's world, built ahead for the preloaded settings.
    spare: Option<Receiver<io::Result<LiveWorld>>>,
}

impl LiveGameShared {
    fn seats<'a>(&'a self, events: &'a Receiver<Lifecycle>) -> ControlSeats<'a> {
        ControlSeats {
            bank: &self.bank,
            lifecycle: events,
            promotion: Some(&self.promotion),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn serve(
    listener: TcpListener,
    profile: Option<d2_gs::d2r::Profile>,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    compression: Compression,
    control: &mut Control,
    tables: &Tables,
    capacity: usize,
    slots: usize,
    stop_at: StopAt,
    ids: RangeInclusive<u16>,
    soj_threshold: Option<NonZeroU32>,
) -> io::Result<()> {
    let (data_root, forced_seed) = control
        .live_world
        .clone()
        .ok_or_else(|| io::Error::other("the live game pool needs the installed data"))?;
    let router_listener = listener.try_clone()?;
    let routes = LogonRoutes::default();
    let routes = &routes;
    let router_stop = StopHandle::default();
    let router_stop = &router_stop;
    let catalogue = control.catalogue.as_ref().map(Catalogue::reader);
    thread::scope(|scope| {
        let mut pool = LivePool {
            scope,
            games: (0..slots).map(|_| None).collect(),
            routes,
            ids,
            capacity,
            compression,
            data_root,
            forced_seed,
            soj: soj_threshold.map(soj::Relay::new),
            spare: None,
        };
        let router = thread::Builder::new()
            .name("d2r-realm-router".into())
            .spawn_scoped(scope, move || {
                // Each game's own admission limit, for every game at once.
                let limit = multi_peer::realm_pending_limit(slots * capacity);
                let mut route = |logon| route_logon(routes, logon);
                if profile.is_some() || realm_proof.is_some() {
                    multi_peer::route_realm_logons_with_proof(
                        router_listener,
                        compression,
                        catalogue,
                        limit,
                        router_stop,
                        profile,
                        realm_proof,
                        &mut route,
                    )
                } else {
                    multi_peer::route_realm_logons(
                        router_listener, compression, catalogue, limit, router_stop, &mut route,
                    )
                }
            })?;
        // The first world builds before the realm learns of the server, so no first join
        // waits on the archives or the world build.
        let control_result = pool
            .start_spare()
            .and_then(|()| pool.await_spare())
            .and_then(|()| control.publish())
            .and_then(|()| crate::host::announce(&listener))
            .and_then(|()| {
                pool.poll(control, tables, stop_at, || router.is_finished())
            });
        router_stop.request_stop();
        let cleanup = pool.finish(control);
        let router_result = router
            .join()
            .map_err(|_| io::Error::other("realm logon router panicked"))
            .and_then(|result| result);
        control_result.and(cleanup).and(router_result)
    })
}

/// A new game's world on the tables all games of the host share.
fn build_shared_world(data_root: &crate::data_source::DataRoot, settings: LiveGameSettings, seed: u32) -> io::Result<LiveWorld> {
    let LiveGameSettings { expansion, difficulty, ladder, .. } = settings;
    let data = LiveData::shared(data_root, expansion, difficulty)?;
    LiveWorld::create_game(Some(data), data_root, expansion, difficulty, ladder, seed)
}

fn route_logon(routes: &LogonRoutes, logon: RealmLogon) -> Result<(), RealmLogon> {
    let Ok(routes) = routes.lock() else {
        return Err(logon);
    };
    match routes.get(&logon.game_id()) {
        // A game whose frame thread already ended drops the logon with its receiver.
        Some(route) => route.send(logon).map_err(|error| error.0),
        None => Err(logon),
    }
}

fn routes_error() -> io::Error {
    io::Error::other("realm logon routes lock poisoned")
}

impl<'scope, 'env> LivePool<'scope, 'env> {
    fn poll(
        &mut self,
        control: &mut Control,
        tables: &Tables,
        stop_at: StopAt,
        router_finished: impl Fn() -> bool,
    ) -> io::Result<()> {
        let should_stop = || router_finished() || stop_at.due(Instant::now());
        let mut next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
        let mut trims = TrimClock::start(Instant::now());
        loop {
            if should_stop() || self.maintain(control)? {
                return Ok(());
            }
            if Instant::now() >= next_heartbeat {
                control.publish()?;
                next_heartbeat = Instant::now() + HEARTBEAT_INTERVAL;
            }
            if let Some(relay) = &mut self.soj {
                let games = self
                    .games
                    .iter_mut()
                    .flatten()
                    .filter_map(|game| game.subscription.as_mut());
                relay.poll(&mut control.store, games)?;
            }
            for _ in 0..REQUESTS_PER_PASS {
                if should_stop() || self.maintain(control)? {
                    return Ok(());
                }
                let Some(packet) = control.store.pop_request(control.gsid)? else {
                    break;
                };
                self.handle(control, &packet, tables)?;
            }
            if trims.is_due(self.games.iter().flatten().count(), Instant::now()) {
                trim_in_background();
            }
            thread::sleep(CONTROL_POLL);
        }
    }

    fn handle(
        &mut self,
        control: &mut Control,
        packet: &[u8],
        tables: &Tables,
    ) -> io::Result<()> {
        let Some(request) = control.decode_request(packet)? else {
            return Ok(());
        };
        match &request.kind {
            RequestKind::Create(create) => {
                // A second game of the same name lost the realm's create race; the realm
                // turns the refusal into a join of the first.
                let name_taken = self.games.iter().flatten().any(|game| {
                    game.hosted
                        .game
                        .as_ref()
                        .is_some_and(|hosted| hosted.name.eq_ignore_ascii_case(&create.game_name))
                });
                let slot = self.games.iter().position(Option::is_none);
                let (Some(slot), false) = (slot, name_taken) else {
                    return control
                        .store
                        .put_reply(request.seqno, &request.reply(SERVER_FULL, 0));
                };
                let Some(game_id) = self.ids.next() else {
                    return control
                        .store
                        .put_reply(request.seqno, &request.reply(SERVER_FULL, 0));
                };
                let game = self.create(game_id, create, control)?;
                // Record the game before a reply whose result might be lost: cleanup still
                // closes it.
                self.games[slot] = Some(game);
                control
                    .store
                    .put_reply(request.seqno, &request.reply(SUCCESS, game_id))?;
                if let Some(catalogue) = &control.catalogue {
                    catalogue.publish_free(game_id, &create.game_name, create.password.is_empty());
                }
                self.update_heartbeat(control);
                control.publish()
            }
            RequestKind::Join(join) => {
                let Some(game) = self.games.iter_mut().flatten().find(|game| {
                    game.shared.game_id == join.game_id && game.shared.game_id == join.token
                }) else {
                    return control
                        .store
                        .put_reply(request.seqno, &request.reply(REFUSED, 0));
                };
                let seats = game.shared.seats(&game.events);
                game.hosted.offer(control, &request, join, tables, &seats)
            }
        }
    }

    /// Allocate seats, start the world build and frame thread, and register the
    /// logon route when the realm creates a game.
    fn create(
        &mut self,
        game_id: u16,
        create: &wire::Create,
        control: &mut Control,
    ) -> io::Result<LiveGame<'scope>> {
        // Establish the game's starting count before publishing it, even for a spare world.
        let (subscription, participant) = self
            .soj
            .as_ref()
            .map(|relay| relay.enroll(&mut control.store, create))
            .transpose()?
            .unzip();
        let catalogue = control.catalogue.clone();
        let mut bank = SeatBank::new(self.capacity);
        let window = Arc::clone(&bank.initial_frame_window);
        let mut hosted = HostedGame::new(game_id, 0);
        hosted.create(create, &mut bank);
        let shared = Arc::new(LiveGameShared {
            game_id,
            bank: Mutex::new(bank),
            window,
            promotion: PromotionGate::default(),
            stop: StopHandle::default(),
        });
        let settings = LiveGameSettings {
            expansion: create.expansion,
            difficulty: create.difficulty,
            ladder: create.ladder,
            edition: create.edition,
        };
        let mut live = LiveRealm::new(self.build_world(settings)?);
        if let Some(founder) = &create.zone_creator {
            live.zones = RealmZones::Pending(founder.clone());
        }
        // Each seat can also begin one occupied period before control retires it.
        let sales = if participant.is_some() { soj::SALE_CAPACITY + self.capacity } else { 0 };
        let (lifecycle, events) = sync_channel(lifecycle_capacity(self.capacity) + sales);
        let (route, logons) = channel();
        let worker = {
            let shared = Arc::clone(&shared);
            let capacity = self.capacity;
            let compression = self.compression;
            let game_edition = create.edition;
            thread::Builder::new()
                .name("d2r-realm-game".into())
                .spawn_scoped(self.scope, move || {
                    let mut application = RealmApplication {
                        bank: &shared.bank,
                        promotion: &shared.promotion,
                        game_id,
                        game_edition,
                        catalogue,
                        attached: [const { None }; MAX_REALM_SEATS],
                        next_unit_id: Arc::new(AtomicU32::new(1)),
                        lifecycle,
                        stop: &shared.stop,
                        window: &shared.window,
                        frames: AnnouncedRealmFrames::default(),
                        live: Some(live),
                        soj: participant,
                    };
                    multi_peer::run_realm_routed(
                        logons,
                        compression,
                        &SEAT_IDENTITIES[..capacity],
                        &mut application,
                        &shared.stop,
                    )
                })?
        };
        self.routes
            .lock()
            .map_err(|_| routes_error())?
            .insert(game_id, route);
        Ok(LiveGame {
            hosted,
            shared,
            events,
            worker,
            subscription,
        })
    }

    /// The game's world: the spare one when the request names its settings (with the
    /// request's ladder flag), otherwise one built from the installed data for the request.
    fn build_world(
        &mut self,
        settings: LiveGameSettings,
    ) -> io::Result<Receiver<io::Result<LiveWorld>>> {
        let spare = ((settings.expansion, settings.difficulty, settings.edition)
            == (PRELOADED_EXPANSION, PRELOADED_DIFFICULTY, PRELOADED_EDITION))
            .then(|| self.spare.take())
            .flatten();
        let took_spare = spare.is_some();
        let (built, building) = sync_channel(1);
        let data_root = self.data_root.for_native_edition(settings.edition);
        let forced_seed = self.forced_seed;
        let participating = self.soj.is_some();
        thread::Builder::new()
            .name("d2r-realm-world".into())
            .spawn_scoped(self.scope, move || {
                let world = match spare {
                    Some(spare) => spare
                        .recv()
                        .map_err(|_| builder_ended())
                        .and_then(|world| world)
                        .map(|mut world| {
                            world.set_ladder(settings.ladder);
                            world
                        }),
                    None => build_shared_world(&data_root, settings, forced_seed),
                };
                // Neither realm mode may trigger a walk from a local sale alone.
                let world = world.map(|mut world| {
                    if participating {
                        world.enable_confirmed_realm_sales();
                    } else {
                        world.set_diablo_clone_trigger(false);
                    }
                    world
                });
                // The game may have closed first; then the world is dropped here.
                let _ = built.send(world);
            })?;
        if took_spare {
            self.start_spare()?;
        }
        Ok(building)
    }

    /// Build the next game's world for the preloaded settings, off the control loop.
    fn start_spare(&mut self) -> io::Result<()> {
        let (built, building) = sync_channel(1);
        let data_root = self.data_root.clone();
        let forced_seed = self.forced_seed;
        thread::Builder::new()
            .name("d2r-realm-world".into())
            .spawn_scoped(self.scope, move || {
                let settings = LiveGameSettings {
                    expansion: PRELOADED_EXPANSION,
                    difficulty: PRELOADED_DIFFICULTY,
                    ladder: false,
                    edition: PRELOADED_EDITION,
                };
                let _ = built.send(build_shared_world(&data_root, settings, forced_seed));
            })?;
        self.spare = Some(building);
        Ok(())
    }

    /// Wait for the spare world. A failed build stays the spare: the game that takes it
    /// reports the failure at its first JoinAct.
    fn await_spare(&mut self) -> io::Result<()> {
        let Some(building) = self.spare.take() else {
            return Ok(());
        };
        let world = building.recv().map_err(|_| builder_ended())?;
        let (built, ready) = sync_channel(1);
        let _ = built.send(world);
        self.spare = Some(ready);
        Ok(())
    }

    /// Drain each game's retirements and saves, then close every game that was reaped or
    /// whose frame thread ended. Returns true once no game can be created or is live.
    fn maintain(&mut self, control: &mut Control) -> io::Result<bool> {
        let now = Instant::now();
        let mut changed = false;
        for entry in &mut self.games {
            let Some(game) = entry else {
                continue;
            };
            let closed = {
                let seats = game.shared.seats(&game.events);
                game.hosted.drain_lifecycle(control, &seats)?;
                seats.current()?.expire_and_seal(now, seats.promotion)
                    || game.worker.is_finished()
            };
            if closed {
                let game = entry.take().expect("checked above");
                close_game(control, self.routes, game)?;
                changed = true;
                continue;
            }
            for event in game.hosted.membership.present(now) {
                control.publish_membership(game.shared.game_id, event)?;
            }
        }
        self.update_heartbeat(control);
        let finished = self.ids.is_empty() && control.heartbeat.live == 0;
        if changed && !finished {
            control.publish()?;
        }
        Ok(finished)
    }

    fn update_heartbeat(&self, control: &mut Control) {
        let live = self.games.iter().flatten().count();
        control.heartbeat.live = live as u32;
        control.heartbeat.full = u8::from(live == self.games.len() || self.ids.is_empty());
    }

    /// Stop every game, then close each after its frame thread drained: the saves commit one
    /// by one, the membership events, closes and the final heartbeat go in one write.
    fn finish(&mut self, control: &mut Control) -> io::Result<()> {
        if let Some(catalogue) = &control.catalogue {
            catalogue.clear();
        }
        for game in self.games.iter().flatten() {
            game.shared.window.finish();
            game.shared.stop.request_stop();
        }
        control.begin_exit();
        let mut result = Ok(());
        for game in self.games.iter_mut().filter_map(Option::take) {
            result = result.and(close_game(control, self.routes, game));
        }
        result.and(control.end_exit())
    }
}

/// Stop a game's frame thread and wait for it, retire its remaining members and send the
/// game's close.
fn close_game(control: &mut Control, routes: &LogonRoutes, game: LiveGame<'_>) -> io::Result<()> {
    let LiveGame {
        mut hosted,
        shared,
        events,
        worker,
        subscription: _,
    } = game;
    if let Some(catalogue) = &control.catalogue {
        catalogue.withdraw(shared.game_id);
    }
    shared.window.finish();
    shared.stop.request_stop();
    let unrouted = routes
        .lock()
        .map_err(|_| routes_error())
        .map(|mut routes| drop(routes.remove(&shared.game_id)));
    let data_result = worker
        .join()
        .map_err(|_| io::Error::other("realm game frame thread panicked"))
        .and_then(|result| result);
    let membership = hosted.finish_membership(control, &shared.seats(&events));
    let close = hosted.close(control);
    unrouted.and(data_result).and(membership).and(close)
}
