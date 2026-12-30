//! Act travel and waypoint access for live games.
//!
//! Each act loads on first entry and remains resident so players can occupy different acts. A
//! worker builds rooms from installed tables, game settings and fixed seeds without advancing live
//! random streams. While it runs, only the traveler waits. Installation adopts the current shared
//! state before resuming travel and deferred commands.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Instant,
};

use crate::{
    act_environment::ActEnvironment,
    data_source::DataRoot,
    egress::{
        frame::{self, STATE_CHANGING_ACT},
        writers,
    },
};
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, skill_casts::CastPacket};

use super::{LiveWorld, PLAYER_UNIT_TYPE, init_level_in_act, players, pmode, start_move};
use crate::live_handoff::LiveGame;
use crate::{
    monster::{components::MonsterRegion, live::Rules},
    path::CollisionMap,
    preset_resources::act1_town::moor_border::{
        room_population::PopulationStart,
        room_tiles::MoorTileStage,
    },
    quest::{Request, act_of_level, hooks},
    world::{
        free_coords,
        generated::{World, WorldSource, WorldTables},
        object_ops::{WaypointTravel, enable_waypoint, new_waypoints},
        portal::{self, PLAYER_SIZE},
        transition,
    },
};

/// Waypoint cooldown after declaring hostility.
const WAYPOINT_HOSTILE_DELAY_MS: u32 = 10_000;
/// Sound played when waypoint travel is refused.
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;


/// The data tables of the room sets, one per difficulty, expansion mode and data root, read
/// once: a new map seed reads and builds only its seed-dependent plan.
static WORLD_TABLES: Mutex<Option<HashMap<(u8, bool, DataRoot), WorldTables>>> = Mutex::new(None);

/// Recover the guarded value. Mutations under these locks cannot panic.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A resident act. Act I supplies the initial map even when play starts elsewhere.
pub(super) struct ActSlot {
    pub(super) act: u8,
    pub(super) world: World<'static>,
    pub(super) room_base: usize,
    /// The act town's spawn subtile (`[0, 0]` until first resolved via `init_level`).
    pub(super) start: [i32; 2],
    /// Day cycle and environment sent in 0x53.
    pub(super) env: ActEnvironment,
    /// Once loaded for admission or travel, the clock keeps running even in a vacant act.
    pub(super) env_active: bool,
}

/// Room set, world and area registration data built outside the frame loop. Installation replaces
/// temporary game state.
pub(super) struct PreparedAct {
    source: Arc<WorldSource>,
    world: World<'static>,
    rules: Rules,
    classes: Vec<Rules>,
    regions: Vec<(i32, MonsterRegion)>,
    map: CollisionMap,
}

/// Immutable build inputs. The region seed and object draw are final, but installation replaces the
/// game stream and GUID counters.
struct ActBuildInput {
    act: u8,
    /// Map seed for act generation.
    map_seed: u32,
    data_root: DataRoot,
    expansion: bool,
    difficulty: u8,
    game: LiveGame,
    start: PopulationStart,
}

enum ActBuild {
    Building { since: Instant, result: mpsc::Receiver<io::Result<PreparedAct>> },
    Ready(io::Result<PreparedAct>),
}

/// One pending build per requested act. Ending the game drops pending results and lets workers
/// finish independently.
#[derive(Default)]
pub(super) struct ActBuilds {
    builds: [Option<ActBuild>; 5],
    /// Build acts synchronously for comparison in tests.
    #[cfg(test)]
    pub(super) in_loop: bool,
    /// Count frame stalls caused by waiting for a worker or building synchronously outside the
    /// comparison run.
    #[cfg(test)]
    pub(super) loop_holds: usize,
}

/// While the destination loads, the traveler remains in state 4 in the original act. Later quest
/// requests and commands wait behind the travel.
pub(super) struct PendingTravel {
    pub(super) client: usize,
    pub(super) act: u8,
    step: TravelStep,
    /// The client's quest requests after the travel, in call order.
    requests: Vec<Request>,
    /// The client's commands after the travel, in arrival order.
    held: Vec<Vec<u8>>,
    since: Instant,
}

enum TravelStep {
    /// Travel requested by a quest or NPC.
    InitLevel { level: i32, spawn_type: i32 },
    /// Destination loading and remaining waypoint processing for 0x49.
    Waypoint(WaypointTravel),
}

/// Build the act's rooms and tile stage from the map seed sent in 0x03. The game retains the rooms
/// it needs until shutdown.
pub(super) fn act_source(data_root: &DataRoot, expansion: bool, difficulty: u8, act: u8, map_seed: u32) -> io::Result<(Arc<WorldSource>, MoorTileStage)> {
    if difficulty >= 3 {
        return Err(io::Error::new(io::ErrorKind::Unsupported, format!("invalid difficulty {difficulty}")));
    }
    let mut archives = data_root.open(expansion).map_err(io::Error::other)?;
    let tables = world_tables(data_root, expansion, difficulty, &mut archives)?;
    let (source, stage) = WorldSource::generate_act(&mut archives, act, map_seed, difficulty, &tables)?;
    Ok((Arc::new(source), stage))
}

/// Read the data tables of every act source of `difficulty`, `expansion` and `data_root`
/// once, ahead of the first build.
pub(super) fn read_world_tables(data_root: &DataRoot, expansion: bool, difficulty: u8) -> io::Result<()> {
    let mut archives = data_root.open(expansion).map_err(io::Error::other)?;
    world_tables(data_root, expansion, difficulty, &mut archives).map(drop)
}

/// The data tables of every act source of `difficulty`, `expansion` and `data_root`, read from
/// `archives` the first time.
fn world_tables(data_root: &DataRoot, expansion: bool, difficulty: u8, archives: &mut crate::data_source::DataSource) -> io::Result<WorldTables> {
    let key = (difficulty, expansion, data_root.clone());
    if let Some(found) = lock(&WORLD_TABLES).as_ref().and_then(|tables| tables.get(&key)) {
        return Ok(found.clone());
    }
    let tables = WorldTables::read(archives, difficulty)?;
    Ok(lock(&WORLD_TABLES).get_or_insert_with(HashMap::new).entry(key).or_insert(tables).clone())
}

/// Build the world, rules, region and collision map using only the supplied inputs.
fn prepare_act(input: ActBuildInput) -> io::Result<PreparedAct> {
    let (source, stage) = act_source(&input.data_root, input.expansion, input.difficulty, input.act, input.map_seed)?;
    let world = World::new(&source, stage, input.start, input.game)?;
    split_prepared(source, world)
}

fn split_prepared(source: Arc<WorldSource>, mut world: World<'static>) -> io::Result<PreparedAct> {
    let (rules, classes) = world.roster_rules()?;
    let map = world.map.take().ok_or_else(|| io::Error::other("the new act holds no collision map"))?;
    let regions = world.level_regions();
    Ok(PreparedAct { source, world, rules, classes, regions, map })
}

pub(super) fn sync_waypoints_from_act(
    acts: &mut [Option<ActSlot>; 5],
    waypoints: &mut Vec<[u16; 8]>,
    client: usize,
    source_act: u8,
) {
    let Some(words) = acts[usize::from(source_act)]
        .as_ref()
        .and_then(|slot| slot.world.waypoints(client).copied())
    else {
        return;
    };
    if waypoints.len() <= client {
        waypoints.resize(client + 1, new_waypoints());
    }
    waypoints[client] = words;
    for (act, slot) in acts.iter_mut().enumerate() {
        if act != usize::from(source_act)
            && let Some(slot) = slot.as_mut()
        {
            slot.world.set_waypoints(client, words);
        }
    }
}

pub(super) fn sync_portal_flags_from_act(
    acts: &mut [Option<ActSlot>; 5],
    portal_flags: &mut Vec<u32>,
    client: usize,
    source_act: u8,
) {
    let Some(flags) = acts[usize::from(source_act)]
        .as_ref()
        .and_then(|slot| slot.world.portal_flags.get(client).copied())
    else {
        return;
    };
    if portal_flags.len() <= client {
        portal_flags.resize(client + 1, 0);
    }
    let merged = portal_flags[client] | flags;
    portal_flags[client] = merged;
    for slot in acts.iter_mut().flatten() {
        if let Some(entry) = slot.world.portal_flags.get_mut(client) {
            *entry = merged;
        }
    }
}

impl LiveWorld {
    /// Act index (`0..=4`) currently occupied by `client`.
    pub(super) fn client_act(&self, index: usize) -> u8 {
        self.client_acts.get(index).copied().unwrap_or(0)
    }

    pub(super) fn act_slot(&self, act: u8) -> &ActSlot {
        self.acts[usize::from(act)].as_ref().expect("act slot loaded")
    }

    pub(super) fn act_slot_mut(&mut self, act: u8) -> &mut ActSlot {
        self.acts[usize::from(act)].as_mut().expect("act slot loaded")
    }

    /// Which loaded act owns global room id `global`.
    pub(super) fn act_of_global_room(&self, global: usize) -> Option<u8> {
        self.acts
            .iter()
            .enumerate()
            .find_map(|(act, slot)| slot.as_ref()?.world.local_room(global).map(|_| act as u8))
    }

    /// Level id of a global room id across all loaded acts.
    pub(super) fn room_level(&self, global: usize) -> Option<i32> {
        self.acts.iter().find_map(|slot| {
            let slot = slot.as_ref()?;
            let local = slot.world.local_room(global)?;
            Some(slot.world.rooms[local].level)
        })
    }

    /// Whether the global room belongs to a town.
    pub(super) fn is_town_room(&self, global: usize) -> bool {
        self.room_level(global).is_some_and(|level| super::TOWN_LEVELS.contains(&level))
    }

    /// Use the saved act for this difficulty, ignoring the high bit. Values above four fall back to
    /// Act I. Neither quest progress nor other players affect the choice.
    pub(super) fn join_act_for(&self, saved_act: u8) -> u8 {
        if saved_act < 5 { saved_act } else { 0 }
    }

    /// Whether act `act` is resident or its off-loop build has started: a JoinAct into it needs
    /// no new act build.
    pub fn act_resident_or_building(&self, act: u8) -> bool {
        let idx = usize::from(self.join_act_for(act));
        self.acts[idx].is_some() || self.act_builds.builds[idx].is_some()
    }

    /// The inputs of act `act`'s build: the game's data, settings and seeds, with the resident
    /// act's game seed and GUIDs as placeholders.
    fn act_build_input(&self, act: u8) -> io::Result<ActBuildInput> {
        let donor = self.acts.iter().find_map(Option::as_ref).ok_or_else(|| io::Error::other("no donor act loaded"))?;
        Ok(ActBuildInput {
            act,
            map_seed: self.rng.map_seed(),
            data_root: self.data_root.clone(),
            expansion: self.expansion,
            difficulty: self.difficulty,
            game: donor.world.live_game(),
            start: PopulationStart {
                game_seed: donor.world.population.game_seed.read(),
                region_seed: self.rng.monster_seed(),
                control_draw: self.rng.object_seed(),
                guids: donor.world.population.guids,
            },
        })
    }

    /// Whether act `act` can be entered without building it in the frame loop: it is resident,
    /// or its off-loop build has finished (a failed build counts: the entry reports it). Starts
    /// the build when neither holds.
    pub(super) fn act_ready(&mut self, act: u8) -> bool {
        let idx = usize::from(act);
        if idx >= self.acts.len() || self.acts[idx].is_some() {
            return true;
        }
        #[cfg(test)]
        if self.act_builds.in_loop {
            return true;
        }
        match self.act_builds.builds[idx].take() {
            Some(ActBuild::Ready(result)) => {
                self.act_builds.builds[idx] = Some(ActBuild::Ready(result));
                true
            }
            Some(ActBuild::Building { since, result }) => match result.try_recv() {
                Ok(built) => {
                    eprintln!("live world: act {act} built off the frame loop in {} ms", since.elapsed().as_millis());
                    self.act_builds.builds[idx] = Some(ActBuild::Ready(built));
                    true
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.act_builds.builds[idx] = Some(ActBuild::Building { since, result });
                    false
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.act_builds.builds[idx] = Some(ActBuild::Ready(Err(io::Error::other(format!("act {act} builder ended without an act")))));
                    true
                }
            },
            None => {
                self.start_act_build(act);
                false
            }
        }
    }

    /// Start act `act`'s build on its own thread.
    fn start_act_build(&mut self, act: u8) {
        let idx = usize::from(act);
        let input = match self.act_build_input(act) {
            Ok(input) => input,
            Err(error) => {
                self.act_builds.builds[idx] = Some(ActBuild::Ready(Err(error)));
                return;
            }
        };
        let (sender, result) = mpsc::channel();
        let spawned = thread::Builder::new().name(format!("act-{act}-builder")).spawn(move || {
            let _ = sender.send(prepare_act(input));
        });
        self.act_builds.builds[idx] = Some(match spawned {
            Ok(_) => ActBuild::Building { since: Instant::now(), result },
            Err(error) => ActBuild::Ready(Err(error)),
        });
    }

    /// Test hosts that run frames unpaced: wait for every act build in flight, as a paced
    /// host's frames would, so a parked travel resumes at the next frame.
    #[cfg(test)]
    pub(super) fn wait_for_act_builds(&mut self) {
        for build in &mut self.act_builds.builds {
            if let Some(ActBuild::Building { result, .. }) = build {
                let built = result.recv().unwrap_or_else(|_| Err(io::Error::other("act builder ended without an act")));
                *build = Some(ActBuild::Ready(built));
            }
        }
    }

    /// Whether a JoinAct whose save names act `saved_act` can run without building its act in
    /// the frame loop (see `act_ready`). Starts the act's build when needed.
    pub fn join_act_ready(&mut self, saved_act: u8) -> bool {
        let act = self.join_act_for(saved_act);
        self.act_ready(act)
    }

    /// Start the act's clock on first use, installing the map if absent. Callers that skipped
    /// `act_ready` may wait for a worker or build synchronously.
    pub(super) fn ensure_act(&mut self, act: u8) -> io::Result<()> {
        let idx = usize::from(act);
        if idx >= self.acts.len() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("InitDrlgAct of act {act}: unknown act")));
        }
        if let Some(slot) = &mut self.acts[idx] {
            slot.env_active = true;
            return Ok(());
        }
        #[cfg(test)]
        if self.act_builds.in_loop {
            let prepared = self.prepare_act_in_loop(act)?;
            return self.install_act(act, prepared);
        }
        let prepared = match self.act_builds.builds[idx].take() {
            Some(ActBuild::Ready(result)) => result,
            Some(ActBuild::Building { since, result }) => {
                #[cfg(test)]
                {
                    self.act_builds.loop_holds += 1;
                }
                eprintln!("live world: the frame loop waits for act {act}'s build");
                let built = result.recv().map_err(|_| io::Error::other(format!("act {act} builder ended without an act")))?;
                eprintln!("live world: act {act} built in {} ms", since.elapsed().as_millis());
                built
            }
            None => {
                #[cfg(test)]
                {
                    self.act_builds.loop_holds += 1;
                }
                eprintln!("live world: act {act} is built in the frame loop");
                prepare_act(self.act_build_input(act)?)
            }
        }?;
        let mut prepared = prepared;
        // Adopt the current game stream, object state, GUIDs, SuperUnique flags and waypoints.
        let donor = self.acts.iter().find_map(Option::as_ref).ok_or_else(|| io::Error::other("no donor act loaded"))?;
        prepared.world.adopt_act_state(&donor.world);
        self.install_act(act, prepared)
    }

    /// Build synchronously in the frame loop for comparison.
    #[cfg(test)]
    fn prepare_act_in_loop(&mut self, act: u8) -> io::Result<PreparedAct> {
        let (source, stage) = act_source(&self.data_root, self.expansion, self.difficulty, act, self.rng.map_seed())?;
        let donor = self.acts.iter().find_map(Option::as_ref).ok_or_else(|| io::Error::other("no donor act loaded"))?;
        let start = PopulationStart {
            game_seed: donor.world.population.game_seed.read(),
            region_seed: self.rng.monster_seed(),
            control_draw: self.rng.object_seed(),
            guids: donor.world.population.guids,
        };
        let next = donor.world.next_act(&source, stage, start)?;
        split_prepared(source, next)
    }

    /// Register players, waypoints, portals, collision, rules, monster region and quest rooms
    /// before storing the act.
    fn install_act(&mut self, act: u8, prepared: PreparedAct) -> io::Result<()> {
        let idx = usize::from(act);
        let PreparedAct { source, world: mut next, mut rules, mut classes, regions, map } = prepared;
        let multiplayer = !self.area.st.closed_non_ladder();
        next.set_multiplayer(multiplayer);
        rules.multiplayer = multiplayer;
        for class in &mut classes {
            class.multiplayer = multiplayer;
        }
        // All acts use the same map seed.
        next.population.set_init_seed_low(self.rng.map_seed());
        let room_base = self.area.st.map.rooms.len();
        next.room_base = room_base;
        next.add_players(self.game.clients.len());
        for (client, words) in self.waypoints.iter().enumerate() {
            next.set_waypoints(client, *words);
        }
        for (client, &flags) in self.portal_flags.iter().enumerate() {
            if let Some(entry) = next.portal_flags.get_mut(client) {
                *entry |= flags;
            }
        }
        let registered_base = self.area.register_act_map(act, rules, classes, regions, map);
        debug_assert_eq!(registered_base, room_base);
        let env = self.new_environment(act);
        if let Some(quests) = self.area.quests_mut() {
            quests.acts_loaded[idx] = true;
            if source.staff_tomb_level != 0 {
                quests.staff_tomb_level = Some(source.staff_tomb_level);
            }
            for (local, entry) in next.rooms.iter().enumerate() {
                let global = (room_base + local) as u32;
                quests.room_levels.insert(global, entry.level);
                let near: Vec<u32> = next.near(local).iter().map(|&n| (room_base + n) as u32).collect();
                quests.adjacent_rooms.insert(global, near);
            }
        }
        self.acts[idx] = Some(ActSlot {
            act,
            world: next,
            room_base,
            start: source.start.subtile,
            env,
            env_active: true,
        });
        Ok(())
    }

    /// A saved eclipse can be pending while only Act I is loaded. Apply it
    /// before the first traveller or joining player samples the new clock.
    fn new_environment(&mut self, act: u8) -> ActEnvironment {
        let mut env = ActEnvironment::new();
        if act == 1
            && let Some(quests) = self.area.quests_mut()
        {
            crate::quest::acts::init_tainted_sun_for_act(quests, act);
            quests.requests.retain(|request| !super::apply_sun_request(&mut env, request));
        }
        env
    }

    /// Start an installed act's clock over, without the eclipse of a joiner who was turned away.
    pub(super) fn restart_environment(&mut self, act: u8) {
        let env = self.new_environment(act);
        if let Some(slot) = &mut self.acts[usize::from(act)] {
            slot.env = env;
        }
    }

    /// Whether `client` waits for an act build (`PendingTravel`).
    pub(super) fn travel_pending(&self, client: usize) -> bool {
        self.pending_travel.iter().any(|travel| travel.client == client)
    }

    /// Park `client`'s travel into act `act` until its build arrives.
    fn park_travel(&mut self, client: usize, act: u8, step: TravelStep) {
        eprintln!("live world: client {client} waits for act {act}'s build before its travel");
        self.pending_travel.push(PendingTravel { client, act, step, requests: Vec::new(), held: Vec::new(), since: Instant::now() });
    }

    /// Defer `request` behind its client's parked travel. False when the request names no
    /// client with a parked travel.
    pub(super) fn hold_request(&mut self, request: &Request) -> bool {
        let Some(client) = request.client() else { return false };
        match self.pending_travel.iter_mut().find(|travel| travel.client == client) {
            Some(travel) => {
                travel.requests.push(request.clone());
                true
            }
            None => false,
        }
    }

    /// Hold `packet` behind its client's parked travel. False when the client has none.
    pub(super) fn hold_command(&mut self, client: usize, packet: &[u8]) -> bool {
        match self.pending_travel.iter_mut().find(|travel| travel.client == client) {
            Some(travel) => {
                travel.held.push(packet.to_vec());
                true
            }
            None => false,
        }
    }

    /// Drop `client`'s parked travel (its departure).
    pub(super) fn drop_travel(&mut self, client: usize) {
        self.pending_travel.retain(|travel| travel.client != client);
    }

    /// Resume ready trips in request order. For each client, travel first, then replay deferred
    /// quest requests and commands.
    pub(super) fn resume_parked_travel(&mut self) -> io::Result<()> {
        let mut at = 0;
        while at < self.pending_travel.len() {
            let act = self.pending_travel[at].act;
            if !self.act_ready(act) {
                at += 1;
                continue;
            }
            let PendingTravel { client, act, step, requests, held, since } = self.pending_travel.remove(at);
            eprintln!("live world: client {client} travels to act {act} after {} ms", since.elapsed().as_millis());
            match step {
                TravelStep::InitLevel { level, spawn_type } => self.host_init_level(client, level, spawn_type)?,
                TravelStep::Waypoint(travel) => {
                    let prev_act = self.area.st.map.active_act;
                    self.area.st.map.active_act = Some(self.client_act(client));
                    let finished = self.finish_waypoint(client, travel);
                    self.area.st.map.active_act = prev_act;
                    if let Err(error) = finished {
                        eprintln!("live world: 0x49 of client {client} failed: {error}");
                    }
                }
            }
            self.apply_quest_requests(requests)?;
            if let Some(peer) = self.slots.get(client).and_then(Option::as_ref).map(|slot| slot.peer) {
                for packet in held {
                    self.apply(peer, &packet);
                }
            }
        }
        Ok(())
    }

    /// Return the joining player's global room and subtile. Draw once from the destination town's
    /// seed, initialize the spawn room and search near `tile * 5 + 3` with mask 0x1c09. Placement
    /// uses that point without a second relocation search.
    pub(super) fn join_spawn(&mut self, act: u8) -> io::Result<(usize, [i32; 2])> {
        let (base, count, town_level) = {
            let slot = self.act_slot(act);
            (slot.room_base, slot.world.rooms.len(), slot.world.town_level)
        };
        let world = &mut self.acts[usize::from(act)].as_mut().expect("act loaded").world;
        world.pull_room_seeds(&self.area);
        let spawned = self
            .area
            .map_mut()
            .with_act_slice(base, count, act, |map| world.init_level(map, town_level, 0, PLAYER_SIZE))?;
        world.push_rooms(&mut self.area);
        let Some((local, at)) = spawned else {
            return Err(io::Error::other(format!("SpawnUnit found no town spawn for act {act} level {town_level}")));
        };
        if self.act_slot(act).start == [0, 0] {
            self.act_slot_mut(act).start = at;
        }
        Ok((base + local, at))
    }

    /// Spawn the corpse like a joining player, then search with size 2, mask 0x9c19 and step 4.
    /// Keep the point even if the search fails. Resolve its room independently among the spawn room
    /// and its neighbors. The point can fall outside them all.
    pub(super) fn body_spawn(&mut self, act: u8) -> io::Result<(Option<usize>, [i32; 2])> {
        const BODY_SIZE: i32 = 2;
        const BODY_MASK: u16 = 0x9c19;
        const BODY_STEP: i32 = 4;
        let (base, count, town_level) = {
            let slot = self.act_slot(act);
            (slot.room_base, slot.world.rooms.len(), slot.world.town_level)
        };
        let world = &mut self.acts[usize::from(act)].as_mut().expect("act loaded").world;
        world.pull_room_seeds(&self.area);
        let placed = self.area.map_mut().with_act_slice(base, count, act, |map| -> io::Result<Option<(Option<usize>, [i32; 2])>> {
            let Some((room, point)) = world.init_level(map, town_level, 0, BODY_SIZE)? else {
                return Ok(None);
            };
            let mut at = point;
            free_coords::with_increment(map, Some(room), &mut at, BODY_SIZE, BODY_MASK, BODY_STEP);
            Ok(Some((map.find_better_nearby_room(Some(room), at[0], at[1]), at)))
        })?;
        world.push_rooms(&mut self.area);
        let Some((local, at)) = placed else {
            return Err(io::Error::other(format!("SpawnUnit found no town spawn for the dead body in act {act} level {town_level}")));
        };
        Ok((local.map(|local| base + local), at))
    }

    /// Draw once from the current town's seed as in [`Self::join_spawn`], then find a free
    /// relocation point. Return the global room and subtile.
    pub(super) fn resolve_act_start(&mut self, act: u8) -> io::Result<(usize, [i32; 2])> {
        let (base, count, town_level) = {
            let slot = self.act_slot(act);
            (slot.room_base, slot.world.rooms.len(), slot.world.town_level)
        };
        let world = &mut self.acts[usize::from(act)].as_mut().expect("act loaded").world;
        world.pull_room_seeds(&self.area);
        let resolved = self.area.map_mut().with_act_slice(base, count, act, |map| -> io::Result<Option<(usize, [i32; 2])>> {
            let Some((room, point)) = world.init_level(map, town_level, 0, PLAYER_SIZE)? else {
                return Ok(None);
            };
            let mut at = point;
            let Some(room) = free_coords::with_increment(map, Some(room), &mut at, PLAYER_SIZE, 0x1c89, 5) else {
                return Ok(None);
            };
            Ok(Some((room, at)))
        })?;
        world.push_rooms(&mut self.area);
        let Some((local, at)) = resolved else {
            return Err(io::Error::other(format!("town start for act {act} level {town_level} not found")));
        };
        self.act_slot_mut(act).start = at;
        Ok((base + local, at))
    }

    /// Move one player to another act while other players remain in their current acts.
    pub(super) fn warp_to_act(&mut self, index: usize, level: i32, spawn_type: i32) -> io::Result<String> {
        let refuse = |reason: String| Err(io::Error::new(io::ErrorKind::Unsupported, reason));
        let old_act = self.client_act(index);
        let dest_act = act_of_level(level);
        if dest_act == old_act {
            return refuse(format!("level {level} is in the current act"));
        }
        if self.slots.get(index).is_none_or(Option::is_none) {
            return refuse(format!("client {index} has no player"));
        }
        if dest_act > 4 {
            return refuse(format!("InitDrlgAct of act {dest_act}: unknown act"));
        }
        // The traveler still occupies the old town during the NPC check, even if spawning fails.
        let old_global_room = self.slots[index].as_ref().and_then(|slot| slot.walker.path.room);
        if old_global_room.is_some_and(|room| self.is_town_room(room)) {
            self.update_npc_proxies_for_act(old_act, false);
        }
        // Run introductions (0x91) and the Act I quest trigger for Lut Gholein before travel.
        let mut stops = Vec::new();
        self.area.with_quests_queued(&mut self.game, |quests, _| {
            if let Some(player) = quests.player_by_client(index) {
                let first = quests.requests.len();
                hooks::on_town_entered(quests, player, level);
                stops.extend(quests.requests.extract_if(first.., |r| matches!(r, Request::Interact { unit: None, .. })));
            }
        });
        // Cain's speakers can issue another command before the next frame. Clear their
        // targets in their own acts while leaving older requests in the queue.
        for stop in stops {
            if let Request::Interact { client, .. } = &stop {
                let act = self.client_act(*client);
                let world = &mut self.acts[usize::from(act)].as_mut().expect("speaker's act loaded").world;
                crate::world::object_effects::apply_quest_object_request(world, &mut self.area, &mut self.game, &stop)?;
            }
        }
        // Enter travel state 5.
        self.game.clients[index].connection_state = STATE_CHANGING_ACT;
        self.game.clients[index].near_rooms_active = false;
        // Load the destination act on first entry.
        self.ensure_act(dest_act)?;
        let (dest_base, dest_len, dest_town_level) = {
            let slot = self.act_slot(dest_act);
            (slot.room_base, slot.world.rooms.len(), slot.world.town_level)
        };
        let dest_world = &mut self.acts[usize::from(dest_act)].as_mut().expect("dest act loaded").world;
        dest_world.pull_room_seeds(&self.area);
        // Find a spawn for the player's size and search nearby with mask 0x1c89 and step 5.
        let spawn = self.area.map_mut().with_act_slice(dest_base, dest_len, dest_act, |map| -> io::Result<Option<(usize, [i32; 2])>> {
            let Some((room, point)) = dest_world.init_level(map, level, spawn_type, PLAYER_SIZE)? else {
                return Ok(None);
            };
            let mut at = point;
            let Some(room) = free_coords::with_increment(map, Some(room), &mut at, PLAYER_SIZE, 0x1c89, 5) else {
                return Ok(None);
            };
            Ok(Some((room, at)))
        })?;
        let Some((local_room, at)) = spawn else {
            return refuse(format!("SpawnUnit / GetFreeCoordinates found no room in level {level} (the client stays in state 5)"));
        };
        if level == dest_town_level && self.act_slot(dest_act).start == [0, 0] {
            self.act_slot_mut(dest_act).start = at;
        }
        let global_room = dest_base + local_room;
        // Remove the departing player from other clients watching its old room (0x0A).
        transition::clear_room_client_visibility(&mut self.game, index, old_global_room);
        // Keep followers in the old rooms until the traveler has received their removals.
        self.area.warp_player_to_act(index, at[0], at[1], global_room as u32);
        // Hide the old act's rooms for the traveler only.
        if let Some(slot) = self.slots[index].as_mut() {
            slot.walker.path.room = None;
        }
        let unit_players = players(&self.slots, &self.game, &self.area, &self.act_slot(old_act).world);
        let hidden = {
            let old_world = &mut self.acts[usize::from(old_act)].as_mut().expect("old act loaded").world;
            old_world.clear_interact_info(index);
            old_world.pull_room_seeds(&self.area);
            let hidden = transition::clear_client_room(old_world, Some(&mut self.area), &mut self.game, &unit_players, index)?;
            old_world.push_rooms(&mut self.area);
            hidden
        };
        self.npc_sync_client_level(index);
        // Send state 5, then the destination seed and town (0x03) and current environment (0x53).
        let time = self.act_slot(dest_act).env.time_of_day();
        let client = &mut self.game.clients[index];
        client.queue_packet(&writers::state_command(5));
        let load = ServerMessage::LoadAct(s2c::LoadAct {
            act: dest_act,
            game_seed: self.rng.map_seed(),
            town_area: dest_town_level as u16,
            object_seed: self.rng.object_seed(),
        });
        client.queue_packet(&load.encode());
        let timer = ServerMessage::ActTimer(s2c::ActTimer { index: time.cycle_index, ticks: time.ticks, eclipse: u8::from(time.eclipse) });
        client.queue_packet(&timer.encode());
        client.act = Some(dest_act);
        client.level_act = Some(dest_act);
        if self.client_acts.len() <= index {
            self.client_acts.resize(index + 1, 0);
        }
        self.client_acts[index] = dest_act;
        let [x, y] = at.map(|v| v as u16);
        if let Some(slot) = self.slots[index].as_mut() {
            // The old room was detached above. Keep the player's speed, facing and
            // SP1 until a movement order at the destination changes them.
            let path = &mut slot.walker.path;
            path.target = super::kept_sp1(&self.game, index, path);
            if !path.finish_relocation(self.area.map(), Some(global_room), at) {
                return Err(io::Error::other("act spawn outside the destination rooms"));
            }
            // Relocation clears the route. An active walk still gets its final
            // movement callback to choose idle in the destination room.
            slot.walker.target = None;
            slot.walker.entity_target = None;
            slot.walker.warp_target = None;
            slot.walker.do_update = false;
            slot.walker.room_link = crate::unit_guids::next_room_link();
        }
        if let Some(unit) = self.game.clients[index].unit.as_mut() {
            unit.position = (u32::from(x), u32::from(y));
        }
        // Reveal the destination rooms and their existing occupants.
        let unit_players = players(&self.slots, &self.game, &self.area, &self.act_slot(dest_act).world);
        {
            let dest_world = &mut self.acts[usize::from(dest_act)].as_mut().expect("dest act loaded").world;
            transition::on_client_room_change(dest_world, Some(&mut self.area), &mut self.game, &unit_players, index, local_room)?;
            dest_world.push_rooms(&mut self.area);
        }
        self.npc_sync_client_level(index);
        sync_portal_flags_from_act(&mut self.acts, &mut self.portal_flags, index, dest_act);
        // Queue the teleport and refresh room visibility for observers.
        let guid = self.game.clients[index].guid;
        self.game.clients[index].unit_room = Some(global_room as u32);
        frame::link_unit(&mut self.game, index);
        self.game.clients[index].teleported = Some(portal::reassign(guid, [x, y]));
        let path = &mut self.slots[index].as_mut().expect("active slot").walker.path;
        transition::update_player_path_visibility(&mut self.game, Some(&self.area), &unit_players, index, path);
        // Observers see the player arrive before followers join in pet-type order.
        let pets_moved = self.area.teleport_player_pets(Some(&mut self.game), index, (at[0], at[1]), global_room as u32);
        // The player's quest level and room follow the destination act; all loaded acts keep
        // their room levels in `quests.room_levels`.
        let dest_level = self.act_slot(dest_act).world.rooms[local_room].level;
        if let Some(quests) = self.area.quests_mut()
            && let Some(player) = quests.player_by_client(index)
        {
            quests.players[player].level = Some(dest_level);
            quests.players[player].room = Some(global_room as u32);
            quests.players[player].client_act = dest_act;
        }
        Ok(format!(
            "ClientWarpToAct client {index} act {old_act}->{dest_act} level {level} room {global_room} (local {local_room}) at {at:?}, {} old rooms hidden, {pets_moved} pets moved",
            hidden.len()
        ))
    }

    /// Route a quest or NPC travel request to a town, another local level or a different act. Log
    /// refused act changes.
    pub(super) fn host_init_level(&mut self, client: usize, level: i32, spawn_type: i32) -> io::Result<()> {
        if self.slots.get(client).is_none_or(Option::is_none) {
            eprintln!("live world: quest warp of client {client} without a player");
            return Ok(());
        }
        let act = self.client_act(client);
        let town_level = self.act_slot(act).world.town_level;
        if level == town_level {
            return self.warp_to_start(client);
        }
        let dest_act = act_of_level(level);
        if dest_act == act {
            // Find a spawn and relocate within the current act.
            match self.with_frame_state(|state, area, game| init_level_in_act(state, area, game, client, level, spawn_type))? {
                Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                    eprintln!("live world: InitLevel of client {client} to level {level} refused: {error}");
                }
                other => other?,
            }
            return Ok(());
        }
        if !self.act_ready(dest_act) {
            self.park_travel(client, dest_act, TravelStep::InitLevel { level, spawn_type });
            return Ok(());
        }
        match self.warp_to_act(client, level, spawn_type) {
            Ok(outcome) => eprintln!("live world: {outcome}"),
            Err(error) if error.kind() == io::ErrorKind::Unsupported => eprintln!("live world: ClientWarpToAct of client {client} refused: {error}"),
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Refuse waypoint travel for ten seconds after declaring hostility, except when the timestamp
    /// is zero. Refusal clears the interaction and plays sound 0x13. On success, load the
    /// destination and walk three subtiles along each axis (0x0D).
    pub(super) fn take_waypoint(&mut self, index: usize, guid: u32, level: u16) -> io::Result<()> {
        let act = self.client_act(index);
        let declared = self.game.clients[index].hostile_delay_tick;
        let tick = self.game.frame.wrapping_mul(40);
        if declared != 0 && declared.wrapping_add(WAYPOINT_HOSTILE_DELAY_MS) > tick {
            self.area.attach_player_event_sound(&mut self.game, index, SOUND_WAYPOINT_REFUSED, true);
            self.act_slot_mut(act).world.clear_interact_info(index);
            return Ok(());
        }
        let Some(slot) = self.slots[index].as_ref() else { return Ok(()) };
        let level = i32::from(level);
        let at = slot.walker.path.subtile().map(i32::from);
        let class = self.game.clients[index].class;
        if let Err(reason) = self.act_slot_mut(act).world.can_take_waypoint(index, guid, level, at, class) {
            eprintln!("live world: 0x49 with waypoint {guid} to level {level} refused: {reason}");
            return Ok(());
        }
        let Some(travel) = self.act_slot_mut(act).world.take_waypoint(index, guid, level) else {
            return Ok(());
        };
        let dest_act = act_of_level(travel.level);
        if dest_act != act && !self.act_ready(dest_act) {
            self.park_travel(index, dest_act, TravelStep::Waypoint(travel));
            return Ok(());
        }
        self.finish_waypoint(index, travel)
    }

    /// Complete waypoint travel once the destination act is available.
    fn finish_waypoint(&mut self, index: usize, travel: WaypointTravel) -> io::Result<()> {
        if self.slots.get(index).is_none_or(Option::is_none) {
            return Ok(());
        }
        let act = self.client_act(index);
        if act_of_level(travel.level) != act {
            match self.warp_to_act(index, travel.level, travel.spawn_kind) {
                Ok(outcome) => eprintln!("live world: {outcome}"),
                Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                    eprintln!("live world: 0x49 ClientWarpToAct of client {index} refused: {error}");
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        } else {
            self.with_frame_state(|state, area, game| init_level_in_act(state, area, game, index, travel.level, travel.spawn_kind))??;
        }
        let dest_act = self.client_act(index);
        let room = self.slots[index].as_ref().and_then(|slot| slot.walker.path.room);
        if let Some(global_room) = room {
            let (base, count) = {
                let s = self.act_slot(dest_act);
                (s.room_base, s.world.rooms.len())
            };
            let dest_world = &mut self.acts[usize::from(dest_act)].as_mut().expect("dest act loaded").world;
            dest_world.pull_room_seeds(&self.area);
            let spawn_local = self.area.map_mut().with_act_slice(base, count, dest_act, |map| {
                dest_world.act_spawn_room(map, travel.level, travel.spawn_kind)
            })?;
            dest_world.push_rooms(&mut self.area);
            if base + spawn_local == global_room {
                let [x, y] = self.slots[index].as_ref().expect("checked above").walker.path.subtile();
                let prev_act = self.area.st.map.active_act;
                self.area.st.map.active_act = Some(dest_act);
                if let Some(slot) = self.slots[index].as_mut() {
                    start_move(&mut slot.walker, &mut self.area, &mut self.game, index, pmode::WALK, [x, y], None);
                }
                self.area.st.map.active_act = prev_act;
                let packet = ServerMessage::Cast(CastPacket::PlayerHit {
                    unit_type: PLAYER_UNIT_TYPE,
                    unit_id: self.game.clients[index].guid,
                    hit_class: 1,
                    x: x.wrapping_add(3),
                    y: y.wrapping_add(3),
                    hit_type: 0,
                    life: 0,
                })
                .encode();
                self.game.clients[index].queue_packet(&packet);
            }
            let at = self.slots[index].as_ref().expect("checked above").walker.path.subtile().map(i32::from);
            if let Some(local_room) = self.act_slot(dest_act).world.local_room(global_room) {
                self.act_slot_mut(dest_act).world.alloc_waypoint_activation(at, local_room);
            }
        }
        Ok(())
    }

    /// Enable the level's waypoint for this difficulty. Return false for levels without a waypoint.
    pub(super) fn enable_level_waypoint(&mut self, client: usize, level: i32) -> bool {
        let Some(id) = self.acts.iter().find_map(|slot| slot.as_ref()?.world.waypoint_id(level)) else {
            return false;
        };
        if self.waypoints.len() <= client {
            self.waypoints.resize(client + 1, new_waypoints());
        }
        let mut words = self.waypoints[client];
        enable_waypoint(&mut words, id);
        self.waypoints[client] = words;
        for slot in self.acts.iter_mut().flatten() {
            slot.world.set_waypoints(client, words);
        }
        true
    }
}

#[cfg(test)]
#[path = "live_world_shrinevar_tests.rs"]
mod shrinevar_tests;

#[cfg(test)]
#[path = "live_world_gameseed_tests.rs"]
mod gameseed_tests;

#[cfg(test)]
#[path = "live_world_act4_city_tests.rs"]
mod act4_city_tests;

#[cfg(test)]
#[path = "live_world_mapseed_tests.rs"]
mod mapseed_tests;

#[cfg(test)]
#[path = "live_world_d2r_tests.rs"]
mod d2r_tests;

#[cfg(test)]
mod tests {
    //! Verify that choosing Warriv's travel menu moves the player to Lut Gholein and enables its
    //! waypoint.

    use std::{collections::BTreeMap, time::Duration};

    use crate::{
        egress::{
            frame::{Client, STATE_IN_GAME},
            vitals::PlayerVitals,
        },
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };
    use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

    use super::super::{LivePlayer, LiveWorld};
    use crate::world::{generated::LUT_GHOLEIN, object_ops::check_waypoint};

    const WARRIV_ACT1: i32 = 0x9b;
    /// The save's quest word of Sisters to the Slaughter, bit 0 (Completed).
    const ANDARIEL_WORD: usize = 6;

    fn split(bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut rest = bytes;
        let mut out = Vec::new();
        while !rest.is_empty() {
            let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("unsplittable server packet {:02x?}", &rest[..rest.len().min(16)]) };
            out.push(rest[..size].to_vec());
            rest = &rest[size..];
        }
        out
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn warriv_moves_the_live_world_to_lut_gholein_and_enables_its_waypoint() {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let client = Client {
            guid: 1,
            unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
        let mut quest_record = [0; 48];
        quest_record[ANDARIEL_WORD] = 1;
        let player = LivePlayer {
            native_items: None,
            client: client.clone(),
            strength: 30,
            dexterity: 20,
            vitality: 25,
            energy: 10,
            armor_class: 5,
            stat_points: 0,
            new_skills: 0,
            gold_bank: 0,
            saved_stats: Vec::new(),
            spoken: 0,
            intro2: 0,
            items: None,
            gold: 0,
            expansion: true,
            difficulty: 0,
            ladder: false,
            quest_record,
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: crate::world::object_ops::new_waypoints(),
            created: false,
            corpse: None,
        };
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        let mut frame = 1;
        let mut sent = Vec::new();
        let mut step = |world: &mut LiveWorld, sent: &mut Vec<Vec<u8>>| {
            world.wait_for_act_builds();
            world.frame(frame, BTreeMap::new()).unwrap();
            sent.extend(split(&world.flush(peer, false).concat()));
            frame += 1;
        };
        let warriv = (0..100)
            .find_map(|_| {
                step(&mut world, &mut sent);
                world.area.revealed_monster_of_class(0, WARRIV_ACT1)
            })
            .expect("Warriv reaches the client");
        let at = world.slots[0].as_ref().unwrap().walker.path.subtile();
        let npc = world.area.menu_npc(warriv).unwrap();
        assert!(
            (i32::from(at[0]) - npc.pos.0).abs() <= 0x32 && (i32::from(at[1]) - npc.pos.1).abs() <= 0x32,
            "Warriv at {:?} within CloseEnoughToInteract of the start {at:?}",
            npc.pos
        );
        let act1_units: Vec<u32> = world.area.st.units.iter().filter(|unit| unit.client.is_none() && unit.kind != u32::MAX).map(|unit| unit.guid).collect();
        let before = sent.len();
        // Select Warriv's first menu option (0x38).
        let mut menu = vec![0x38];
        menu.extend_from_slice(&0u32.to_le_bytes());
        menu.extend_from_slice(&warriv.to_le_bytes());
        menu.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer, &menu);
        let ready = (0..200).find(|_| {
            step(&mut world, &mut sent);
            let load = sent[before..].iter().position(|p| p[0] == 0x03);
            load.is_some_and(|load| sent[before + load..].iter().any(|p| p.as_slice() == [0x04]))
        });
        let ops: Vec<u8> = sent[before..].iter().map(|p| p[0]).collect();
        assert!(ready.is_some(), "no 0x04 after the act change: {ops:02x?}");
        let load = before + sent[before..].iter().position(|p| p[0] == 0x03).unwrap();
        assert_eq!(sent[load - 1], vec![0x05], "SendStateCommand(5) precedes the 0x03: {ops:02x?}");
        let Ok(ServerMessage::LoadAct(new_act)) = ServerMessage::decode(&sent[load]) else { panic!("0x03 decodes") };
        assert_eq!(
            (new_act.act, new_act.game_seed, new_act.town_area, new_act.object_seed),
            (1, world.rng.map_seed(), LUT_GHOLEIN as u16, world.rng.object_seed())
        );
        let Ok(ServerMessage::ActTimer(_)) = ServerMessage::decode(&sent[load + 1]) else { panic!("the 0x53 follows the 0x03: {ops:02x?}") };
        let Ok(ServerMessage::RoomAdd(first)) = ServerMessage::decode(&sent[load + 2]) else { panic!("a room reveal follows the 0x53: {ops:02x?}") };
        assert_eq!(i32::from(first.area), LUT_GHOLEIN);
        let hides = sent[before..load - 1].iter().filter(|p| p[0] == 0x08).count();
        assert!(hides > 0, "the old rooms' 0x08 precede the state command: {ops:02x?}");
        // Only client 0 moves to Act II. Act I remains loaded.
        assert_eq!(world.client_act(0), 1);
        assert!(world.acts[0].is_some(), "Act I stays loaded in the first act slot");
        assert_eq!(world.act_slot(1).world.town_level, LUT_GHOLEIN);
        let room = world.slots[0].as_ref().unwrap().walker.path.room.expect("a room in Lut Gholein");
        assert_eq!(world.room_level(room), Some(LUT_GHOLEIN));
        let unit = world.area.st.units.iter().find(|unit| unit.client == Some(0)).unwrap();
        assert_eq!(unit.room, Some(room as u32));
        assert!(world.area.revealed_monster_of_class(0, WARRIV_ACT1).is_none(), "Act I Warriv is no longer revealed to client 0");
        assert_eq!(world.area.quests().unwrap().players[0].level, Some(LUT_GHOLEIN), "the quest level follows the act change");
        // Travel unlocks the Lut Gholein waypoint.
        let id = world.act_slot(1).world.waypoint_id(LUT_GHOLEIN).expect("Lut Gholein's waypoint id");
        assert!(check_waypoint(world.act_slot(1).world.waypoints(0).unwrap(), id), "{:04x?}", world.act_slot(1).world.waypoints(0));
        // Acknowledge the Act II cutscene with 0x48 after 0x61 0x02.
        world.apply(peer, &[0x48]);
        // The new act's town population reaches the client.
        for _ in 0..50 {
            step(&mut world, &mut sent);
        }
        let mut act2_npcs: Vec<i32> = world.area.st.units.iter().filter(|unit| unit.client.is_none() && unit.kind != u32::MAX).map(|unit| unit.class_id).collect();
        act2_npcs.dedup();
        act2_npcs.retain(|&class| world.area.revealed_monster_of_class(0, class).is_some());
        assert!(!act2_npcs.is_empty() && !act2_npcs.contains(&WARRIV_ACT1), "Lut Gholein's units: {act2_npcs:x?}");
        // Plan a route to the waypoint for the TCP test and exercise waypoint travel in process.
        let (route, wp_at) = lut_gholein_waypoint_route(std::path::Path::new(&data), world.act_slot(1).start);
        for level in [0x2a, 0x2b, 0x2c, 0x2e] {
            assert!(world.enable_level_waypoint(0, level));
        }
        for leg in &route {
            let mut cmd = vec![0x03];
            cmd.extend_from_slice(&leg[0].to_le_bytes());
            cmd.extend_from_slice(&leg[1].to_le_bytes());
            world.apply(peer, &cmd);
            for _ in 0..80 {
                step(&mut world, &mut sent);
                let pos = world.slots[0].as_ref().unwrap().walker.path.subtile();
                if (i32::from(pos[0]) - i32::from(leg[0])).abs() <= 2 && (i32::from(pos[1]) - i32::from(leg[1])).abs() <= 2 {
                    break;
                }
            }
        }
        let wp_guid = world
            .act_slot(1)
            .world
            .objects
            .iter()
            .find(|o| o.shape.operate == crate::world::object_ops::operate::WAYPOINT && world.act_slot(1).world.rooms[o.room].level == LUT_GHOLEIN)
            .expect("Lut Gholein waypoint reached")
            .guid;
        // Wait past WAYPOINT_HOSTILE_DELAY_MS (250 frames).
        while world.game.frame <= 260 {
            step(&mut world, &mut sent);
        }
        let mut interact = vec![0x13];
        interact.extend_from_slice(&2u32.to_le_bytes());
        interact.extend_from_slice(&wp_guid.to_le_bytes());
        let before_wp = sent.len();
        world.apply(peer, &interact);
        for _ in 0..30 {
            step(&mut world, &mut sent);
            if sent[before_wp..].iter().any(|p| p[0] == 0x63) {
                break;
            }
        }
        assert!(sent[before_wp..].iter().any(|p| p[0] == 0x63), "0x63 waypoint menu from Lut Gholein waypoint (route={route:?})");
        let mut take = vec![0x49];
        take.extend_from_slice(&wp_guid.to_le_bytes());
        take.extend_from_slice(&0x2au32.to_le_bytes());
        world.apply(peer, &take);
        for _ in 0..5 {
            step(&mut world, &mut sent);
        }
        let room = world.slots[0].as_ref().unwrap().walker.path.room.expect("a room in Dry Hills");
        assert_eq!(world.room_level(room), Some(0x2a), "0x49 took the player to Dry Hills");
        eprintln!(
            "live world act change: {} old units, {} hides, Act II units {act2_npcs:x?}, start={:?}, wp={wp_at:?}, route={route:?}",
            act1_units.len(),
            hides,
            world.act_slot(1).start
        );
    }

    /// Open-cell BFS legs (every 8th step) from Lut Gholein's start to a cell beside its
    /// waypoint on `COMMITTED_MAP_SEED`.
    fn lut_gholein_waypoint_route(data: &std::path::Path, from: [i32; 2]) -> (Vec<[u16; 2]>, [i32; 2]) {
        use std::collections::{HashMap, VecDeque};
        use crate::live_handoff::LiveGame;
        use crate::{
            path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
            preset_resources::act1_town::moor_border::room_population::PopulationStart,
            seed::Seed,
            world::generated::{COMMITTED_MAP_SEED, World, WorldSource},
        };
        let mut archives = crate::data_source::DataSource::open_legacy(data, true).unwrap();
        let (source, stage) = WorldSource::generate_act2(&mut archives, COMMITTED_MAP_SEED).unwrap();
        let start = PopulationStart {
            game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
            region_seed: 0x13579bdf,
            control_draw: 0x0badf00d,
            guids: [41, 17, 3],
        };
        let mut world = World::new(&source, stage, start, LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();
        world.stamp_all_near = true;
        let mut map = world.map.take().unwrap();
        let mut previous = None;
        for room in 0..world.town_count {
            world.swap_active(&mut map, previous, Some(room)).unwrap();
            world.init_new_rooms(&mut map).unwrap();
            previous = Some(room);
        }
        let wp = world
            .objects
            .iter()
            .find(|o| o.shape.operate == crate::world::object_ops::operate::WAYPOINT && world.rooms[o.room].level == LUT_GHOLEIN)
            .expect("Lut Gholein waypoint");
        let wp_at = wp.position;
        let [sx, sy] = wp.shape.size;
        let [ox, oy] = [wp_at[0] - sx / 2, wp_at[1] - sy / 2];
        let area = [ox - 1, oy - 1, ox + sx + 1, oy + sy + 1];
        let open = |x: i32, y: i32| {
            let room = map.room_at(x, y);
            room.is_some() && !map.block_player_type(room, x, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
        };
        let mut tree: HashMap<[i32; 2], ([i32; 2], u32)> = HashMap::from([(from, (from, 0))]);
        let mut queue = VecDeque::from([from]);
        while let Some(at) = queue.pop_front() {
            let depth = tree[&at].1;
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let next = [at[0] + dx, at[1] + dy];
                if !tree.contains_key(&next) && open(next[0], next[1]) {
                    tree.insert(next, (at, depth + 1));
                    queue.push_back(next);
                }
            }
        }
        let goal = *tree
            .iter()
            .filter(|(at, _)| (area[0]..=area[2]).contains(&at[0]) && (area[1]..=area[3]).contains(&at[1]))
            .min_by_key(|&(at, &(_, depth))| (depth, *at))
            .expect("reachable cell beside Lut Gholein waypoint")
            .0;
        let mut path = vec![goal];
        while let Some(&(parent, depth)) = tree.get(path.last().unwrap()) {
            if depth == 0 {
                break;
            }
            path.push(parent);
        }
        path.reverse();
        let mut points: Vec<[u16; 2]> = path.iter().copied().skip(8).step_by(8).map(|p| p.map(|v| v as u16)).collect();
        if points.last() != Some(&goal.map(|v| v as u16)) {
            points.push(goal.map(|v| v as u16));
        }
        (points, wp_at)
    }

    /// Open-cell BFS legs in Act II or Act III from `from` to within `box_area` `[x0, y0, x1, y1]`.
    fn town_bfs_route(data: &std::path::Path, act: u8, from: [i32; 2], target_box: impl Fn(&crate::world::generated::World<'_>) -> ([i32; 4], [i32; 2])) -> (Vec<[u16; 2]>, [i32; 2]) {
        use std::collections::{HashMap, VecDeque};
        use crate::live_handoff::LiveGame;
        use crate::{
            path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
            preset_resources::act1_town::moor_border::room_population::PopulationStart,
            seed::Seed,
            world::generated::{COMMITTED_MAP_SEED, World, WorldSource},
        };
        let mut archives = crate::data_source::DataSource::open_legacy(data, true).unwrap();
        let (source, stage) = match act {
            1 => WorldSource::generate_act2(&mut archives, COMMITTED_MAP_SEED).unwrap(),
            2 => WorldSource::generate_act3(&mut archives, COMMITTED_MAP_SEED).unwrap(),
            _ => WorldSource::generate(&mut archives, COMMITTED_MAP_SEED).unwrap(),
        };
        let start = PopulationStart {
            game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
            region_seed: 0x13579bdf,
            control_draw: 0x0badf00d,
            guids: [41, 17, 3],
        };
        let mut world = World::new(&source, stage, start, LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();
        world.stamp_all_near = true;
        let mut map = world.map.take().unwrap();
        let mut previous = None;
        for room in 0..world.town_count {
            world.swap_active(&mut map, previous, Some(room)).unwrap();
            world.init_new_rooms(&mut map).unwrap();
            previous = Some(room);
        }
        let (area, target_pos) = target_box(&world);
        let open = |x: i32, y: i32| {
            let room = map.room_at(x, y);
            room.is_some() && !map.block_player_type(room, x, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
        };
        let mut tree: HashMap<[i32; 2], ([i32; 2], u32)> = HashMap::from([(from, (from, 0))]);
        let mut queue = VecDeque::from([from]);
        while let Some(at) = queue.pop_front() {
            let depth = tree[&at].1;
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let next = [at[0] + dx, at[1] + dy];
                if !tree.contains_key(&next) && open(next[0], next[1]) {
                    tree.insert(next, (at, depth + 1));
                    queue.push_back(next);
                }
            }
        }
        let goal = *tree
            .iter()
            .filter(|(at, _)| (area[0]..=area[2]).contains(&at[0]) && (area[1]..=area[3]).contains(&at[1]))
            .min_by_key(|&(at, &(_, depth))| (depth, *at))
            .expect("reachable cell beside target")
            .0;
        let mut path = vec![goal];
        while let Some(&(parent, depth)) = tree.get(path.last().unwrap()) {
            if depth == 0 {
                break;
            }
            path.push(parent);
        }
        path.reverse();
        let mut points: Vec<[u16; 2]> = path.iter().copied().skip(8).step_by(8).map(|p| p.map(|v| v as u16)).collect();
        if points.last() != Some(&goal.map(|v| v as u16)) {
            points.push(goal.map(|v| v as u16));
        }
        (points, target_pos)
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn meshif_moves_the_live_world_to_kurast_docks_and_reverse_travel_returns() {
        use crate::preset_resources::act1_town::moor_border::room_population::MONSTER;
        use crate::quest::{get, qs, real};
        use crate::world::generated::{KURAST_DOCKTOWN, TOWN_LEVEL};
        const MESHIF_ACT2: i32 = 0xd2;
        const MESHIF_ACT3: i32 = 0x108;
        const WARRIV_ACT2: i32 = 0xaf;
        const TOMBS_WORD: usize = 14;

        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data_path = std::path::Path::new(&data);
        let client = Client {
            guid: 1,
            unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
        let mut quest_record = [0; 48];
        quest_record[ANDARIEL_WORD] = 1;
        quest_record[TOMBS_WORD] = 1;
        let player = LivePlayer {
            native_items: None,
            client: client.clone(),
            strength: 30,
            dexterity: 20,
            vitality: 25,
            energy: 10,
            armor_class: 5,
            stat_points: 0,
            new_skills: 0,
            gold_bank: 0,
            saved_stats: Vec::new(),
            spoken: 0,
            intro2: 0,
            items: None,
            gold: 0,
            expansion: true,
            difficulty: 0,
            ladder: false,
            quest_record,
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: crate::world::object_ops::new_waypoints(),
            created: false,
            corpse: None,
        };
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data_path), &player, 1).unwrap();
        let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        let mut frame = 1;
        let mut sent = Vec::new();
        let step = |world: &mut LiveWorld, sent: &mut Vec<Vec<u8>>, frame: &mut u32| {
            world.wait_for_act_builds();
            world.frame(*frame, BTreeMap::new()).unwrap();
            sent.extend(split(&world.flush(peer, false).concat()));
            *frame += 1;
        };
        let walk_route = |world: &mut LiveWorld, sent: &mut Vec<Vec<u8>>, route: &[[u16; 2]], frame: &mut u32| {
            for leg in route {
                let mut cmd = vec![0x03];
                cmd.extend_from_slice(&leg[0].to_le_bytes());
                cmd.extend_from_slice(&leg[1].to_le_bytes());
                world.apply(peer, &cmd);
                for _ in 0..80 {
                    step(world, sent, frame);
                    let pos = world.slots[0].as_ref().unwrap().walker.path.subtile();
                    if (i32::from(pos[0]) - i32::from(leg[0])).abs() <= 2 && (i32::from(pos[1]) - i32::from(leg[1])).abs() <= 2 {
                        break;
                    }
                }
            }
        };
        // 1. Act I -> Act II via Warriv.
        let warriv = (0..100).find_map(|_| {
            step(&mut world, &mut sent, &mut frame);
            world.area.revealed_monster_of_class(0, WARRIV_ACT1)
        }).expect("Warriv");
        let mut menu = vec![0x38];
        menu.extend_from_slice(&0u32.to_le_bytes());
        menu.extend_from_slice(&warriv.to_le_bytes());
        menu.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer, &menu);
        for _ in 0..80 {
            step(&mut world, &mut sent, &mut frame);
            if world.client_act(0) == 1 && world.game.clients[0].connection_state == STATE_IN_GAME {
                break;
            }
        }
        assert_eq!(world.client_act(0), 1);
        assert_eq!(world.act_slot(1).world.town_level, LUT_GHOLEIN);
        world.apply(peer, &[0x48]);

        // 2. Plan and walk to Meshif in Lut Gholein -> Act III (Kurast Docks).
        let (meshif_route, meshif_pos) = town_bfs_route(data_path, 1, world.act_slot(1).start, |w| {
            let p = w.population.units.iter().find(|u| u.kind == MONSTER && u.class == MESHIF_ACT2).expect("Meshif").position;
            ([p[0] - 0x28, p[1] - 0x28, p[0] + 0x28, p[1] + 0x28], p)
        });
        walk_route(&mut world, &mut sent, &meshif_route, &mut frame);
        let meshif = (0..100).find_map(|_| {
            step(&mut world, &mut sent, &mut frame);
            world.area.revealed_monster_of_class(0, MESHIF_ACT2)
        }).expect("Meshif revealed");
        let before_a3 = sent.len();
        let mut menu = vec![0x38];
        menu.extend_from_slice(&0u32.to_le_bytes());
        menu.extend_from_slice(&meshif.to_le_bytes());
        menu.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer, &menu);
        assert!(world.travel_pending(0));
        assert!(world.is_cutscene_pending(0));
        let before = world.save_state(peer);
        assert_eq!(before.act, Some(1));
        assert!(!get(&before.quests.unwrap().1, real::ABLE_ACT3, qs::COMPLETED));
        let ready = (0..200).find(|_| {
            step(&mut world, &mut sent, &mut frame);
            let load = sent[before_a3..].iter().position(|p| p[0] == 0x03);
            load.is_some_and(|load| sent[before_a3 + load..].iter().any(|p| p.as_slice() == [0x04]))
        });
        assert!(ready.is_some(), "no 0x04 after Meshif Act III warp");
        let trip = &sent[before_a3..];
        let load = trip.iter().position(|p| matches!(ServerMessage::decode(p), Ok(ServerMessage::LoadAct(_)))).unwrap();
        let cinematic = trip.iter().position(|p| matches!(ServerMessage::decode(p), Ok(ServerMessage::Cinematic(c)) if c.cinematic == 3)).unwrap();
        assert!(load < cinematic);
        let record = world.save_state(peer).quests.unwrap().1;
        assert!(get(&record, real::STAFF, qs::COMPLETED));
        assert!(get(&record, real::ABLE_ACT3, qs::COMPLETED));
        assert_eq!(world.client_act(0), 2);
        assert_eq!(world.act_slot(2).world.town_level, KURAST_DOCKTOWN);
        let kd_wp_id = world.act_slot(2).world.waypoint_id(KURAST_DOCKTOWN).expect("Kurast Docks wp id");
        assert!(check_waypoint(world.act_slot(2).world.waypoints(0).unwrap(), kd_wp_id));
        world.apply(peer, &[0x48]);

        // 3. Plan route to Kurast Docks waypoint and take 0x49 to Spider Forest (0x4c) and back.
        let kd_start = world.act_slot(2).start;
        let (kd_wp_route, kd_wp_at) = town_bfs_route(data_path, 2, kd_start, |w| {
            let wp = w.objects.iter().find(|o| o.shape.operate == crate::world::object_ops::operate::WAYPOINT && w.rooms[o.room].level == KURAST_DOCKTOWN).expect("Kurast Docks wp");
            let [sx, sy] = wp.shape.size;
            let [ox, oy] = [wp.position[0] - sx / 2, wp.position[1] - sy / 2];
            ([ox - 1, oy - 1, ox + sx + 1, oy + sy + 1], wp.position)
        });
        let (kd_meshif_route, kd_meshif_at) = town_bfs_route(data_path, 2, kd_start, |w| {
            let p = w.population.units.iter().find(|u| u.kind == MONSTER && u.class == MESHIF_ACT3).expect("Meshif3").position;
            ([p[0] - 0x20, p[1] - 0x20, p[0] + 0x20, p[1] + 0x20], p)
        });
        let (kd_wp_to_meshif, _) = town_bfs_route(data_path, 2, kd_wp_at, |w| {
            let p = w.population.units.iter().find(|u| u.kind == MONSTER && u.class == MESHIF_ACT3).expect("Meshif3").position;
            ([p[0] - 0x20, p[1] - 0x20, p[0] + 0x20, p[1] + 0x20], p)
        });
        eprintln!(
            "act3 routes: lut_meshif={meshif_pos:?} route={meshif_route:?}\n  kd_start={kd_start:?} kd_wp={kd_wp_at:?} wp_route={kd_wp_route:?}\n  kd_meshif={kd_meshif_at:?} meshif_route={kd_meshif_route:?}\n  kd_wp_to_meshif={kd_wp_to_meshif:?}"
        );
        // Enable Spider Forest waypoint, walk to Kurast Docks wp, take 0x49 to 0x4c, then back to 0x4b.
        assert!(world.enable_level_waypoint(0, 0x4c));
        walk_route(&mut world, &mut sent, &kd_wp_route, &mut frame);
        let wp_guid = world
            .act_slot(2)
            .world
            .objects
            .iter()
            .find(|o| o.shape.operate == crate::world::object_ops::operate::WAYPOINT && world.act_slot(2).world.rooms[o.room].level == KURAST_DOCKTOWN)
            .expect("Kurast Docks wp object")
            .guid;
        while world.game.frame <= 260 {
            step(&mut world, &mut sent, &mut frame);
        }
        let mut interact = vec![0x13];
        interact.extend_from_slice(&2u32.to_le_bytes());
        interact.extend_from_slice(&wp_guid.to_le_bytes());
        let before_wp = sent.len();
        world.apply(peer, &interact);
        for _ in 0..30 {
            step(&mut world, &mut sent, &mut frame);
            if sent[before_wp..].iter().any(|p| p[0] == 0x63) {
                break;
            }
        }
        assert!(sent[before_wp..].iter().any(|p| p[0] == 0x63));
        let mut take = vec![0x49];
        take.extend_from_slice(&wp_guid.to_le_bytes());
        take.extend_from_slice(&0x4cu32.to_le_bytes());
        world.apply(peer, &take);
        for _ in 0..10 {
            step(&mut world, &mut sent, &mut frame);
        }
        let room = world.slots[0].as_ref().unwrap().walker.path.room.expect("Spider Forest room");
        assert_eq!(world.room_level(room), Some(0x4c));

        // 4. Reverse travel: take Spider Forest wp back to Lut Gholein (0x28, cross-act 2 -> 1),
        //    then Warriv2 (0xaf) back to Rogue Encampment (0x01, mode 5, 1 -> 0).
        let sf_wp_guid = world
            .act_slot(2)
            .world
            .objects
            .iter()
            .find(|o| o.shape.operate == crate::world::object_ops::operate::WAYPOINT && world.act_slot(2).world.rooms[o.room].level == 0x4c)
            .expect("Spider Forest wp object")
            .guid;
        let mut interact = vec![0x13];
        interact.extend_from_slice(&2u32.to_le_bytes());
        interact.extend_from_slice(&sf_wp_guid.to_le_bytes());
        world.apply(peer, &interact);
        for _ in 0..20 {
            step(&mut world, &mut sent, &mut frame);
        }
        let mut take = vec![0x49];
        take.extend_from_slice(&sf_wp_guid.to_le_bytes());
        take.extend_from_slice(&(LUT_GHOLEIN as u32).to_le_bytes());
        world.apply(peer, &take);
        for _ in 0..100 {
            step(&mut world, &mut sent, &mut frame);
            if world.client_act(0) == 1 && world.game.clients[0].connection_state == STATE_IN_GAME {
                break;
            }
        }
        assert_eq!(world.client_act(0), 1, "cross-act waypoint returned to Lut Gholein");

        // Save state preserves Kurast Docks waypoint (id 18) and Lut Gholein waypoint (id 9).
        let saved = world.save_state(peer);
        let (_, saved_wps) = saved.waypoints.expect("LiveSave records waypoints");
        assert!(check_waypoint(&saved_wps, kd_wp_id), "saved waypoints keep Kurast Docks wp");
        assert!(check_waypoint(&saved_wps, world.act_slot(1).world.waypoint_id(LUT_GHOLEIN).unwrap()), "saved waypoints keep Lut Gholein wp");

        // Reverse NPC travel: Warriv2 (0xaf, mode 5) back to Rogue Encampment (Act I).
        // Walk within 0x10 of Warriv2's caravan spot so adjacent retired rooms wake and restore him
        // even after his MapAI moved him before Lut Gholein idled out.
        let (warriv2_route, _) = town_bfs_route(data_path, 1, world.slots[0].as_ref().unwrap().walker.path.subtile().map(i32::from), |w| {
            let p = w.population.units.iter().find(|u| u.kind == MONSTER && u.class == WARRIV_ACT2).expect("Warriv2").position;
            ([p[0] - 0x10, p[1] - 0x10, p[0] + 0x10, p[1] + 0x10], p)
        });
        walk_route(&mut world, &mut sent, &warriv2_route, &mut frame);
        let warriv2 = (0..100)
            .find_map(|_| {
                step(&mut world, &mut sent, &mut frame);
                world.area.revealed_monster_of_class(0, WARRIV_ACT2)
            })
            .expect("Warriv2 revealed");
        let mut menu = vec![0x38];
        menu.extend_from_slice(&0u32.to_le_bytes());
        menu.extend_from_slice(&warriv2.to_le_bytes());
        menu.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer, &menu);
        for _ in 0..100 {
            step(&mut world, &mut sent, &mut frame);
            if world.client_act(0) == 0 && world.game.clients[0].connection_state == STATE_IN_GAME {
                break;
            }
        }
        assert_eq!(world.client_act(0), 0, "Warriv2 mode 5 returned to Rogue Encampment");
        assert_eq!(world.act_slot(0).world.town_level, TOWN_LEVEL);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn two_players_occupy_different_acts_concurrently_and_reunite() {
        use crate::world::generated::{KURAST_DOCKTOWN, TOWN_LEVEL};
        const TOMBS_WORD: usize = 14;
        const DRY_HILLS: i32 = 0x2a;
        const SOUND_WAYPOINT_REFUSED: u16 = 0x13;

        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data_path = std::path::Path::new(&data);

        let make_player = |guid: u32, name: &str| {
            let client = Client {
                guid,
                level: 10,
                char_name: name.as_bytes().to_vec(),
                unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
                party_id: crate::egress::frame::NO_PARTY,
                ..Client::default()
            };
            let mut quest_record = [0; 48];
            quest_record[ANDARIEL_WORD] = 1;
            quest_record[TOMBS_WORD] = 1;
            let player = LivePlayer {
                native_items: None,
                client: client.clone(),
                strength: 30,
                dexterity: 20,
                vitality: 25,
                energy: 10,
                armor_class: 5,
                stat_points: 0,
                new_skills: 0,
                gold_bank: 0,
                saved_stats: Vec::new(),
                spoken: 0,
                intro2: 0,
                items: None,
                gold: 0,
                expansion: true,
                difficulty: 0,
                ladder: false,
                quest_record,
                hireling: None,
                act: 0,
                skills: Vec::new(),
                golem: None,
                hands: None,
                hotkeys: None,
                hireling_items: Vec::new(),
                waypoints: crate::world::object_ops::new_waypoints(),
                created: false,
                corpse: None,
            };
            (client, player)
        };

        let (alpha_client, alpha_player) = make_player(1, "MultiAlpha");
        let (beta_client, beta_player) = make_player(2, "MultiBeta");
        let peer_a = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        let peer_b = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };

        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data_path), &alpha_player, 1).unwrap();
        world.admit(peer_a, alpha_client, &alpha_player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.admit(peer_b, beta_client, &beta_player, &[], None, &|_, _, _| Ok(())).unwrap();
        // Hostility requires character level 9 or higher.
        for unit in &mut world.area.st.units {
            if unit.client.is_some() {
                unit.set(12, 10);
            }
        }
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.game.clients[1].connection_state = STATE_IN_GAME;

        let mut frame = 1u32;
        let mut sent_a = Vec::new();
        let mut sent_b = Vec::new();
        let step = |world: &mut LiveWorld, sent_a: &mut Vec<Vec<u8>>, sent_b: &mut Vec<Vec<u8>>, frame: &mut u32| {
            world.wait_for_act_builds();
            world.frame(*frame, BTreeMap::new()).unwrap();
            sent_a.extend(split(&world.flush(peer_a, false).concat()));
            sent_b.extend(split(&world.flush(peer_b, false).concat()));
            *frame += 1;
        };

        // 1. Both players see Warriv in Act I and form a party.
        let warriv = (0..100)
            .find_map(|_| {
                step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
                world.area.revealed_monster_of_class(1, WARRIV_ACT1)
            })
            .expect("Warriv revealed to Beta");
        assert_eq!(world.client_act(0), 0);
        assert_eq!(world.client_act(1), 0);

        // Party invite Alpha -> Beta (0x5E action 6), accept Beta -> Alpha (0x5E action 8).
        let mut invite = vec![0x5E, 6];
        invite.extend_from_slice(&2u32.to_le_bytes());
        world.apply(peer_a, &invite);
        step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        let mut accept = vec![0x5E, 8];
        accept.extend_from_slice(&1u32.to_le_bytes());
        world.apply(peer_b, &accept);
        step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        assert_ne!(world.game.clients[0].party_id, 0xFFFF, "Alpha joined party");
        assert_eq!(world.game.clients[0].party_id, world.game.clients[1].party_id, "Alpha and Beta share a party");

        // 2. Beta travels with Warriv while Alpha stays in Act I.
        let before_a = sent_a.len();
        let before_b = sent_b.len();
        let mut menu = vec![0x38];
        menu.extend_from_slice(&0u32.to_le_bytes());
        menu.extend_from_slice(&warriv.to_le_bytes());
        menu.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer_b, &menu);
        let ready = (0..200).find(|_| {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
            let load = sent_b[before_b..].iter().position(|p| p[0] == 0x03);
            load.is_some_and(|load| sent_b[before_b + load..].iter().any(|p| p.as_slice() == [0x04]))
        });
        assert!(ready.is_some(), "Beta reached Act II 0x04 while Alpha stayed in Act I");
        assert_eq!(world.client_act(0), 0, "Alpha stayed in Act I");
        assert_eq!(world.client_act(1), 1, "Beta moved to Act II");
        assert!(world.acts[0].is_some() && world.acts[1].is_some(), "Acts I and II both resident");
        assert_eq!(world.game.clients[0].party_id, world.game.clients[1].party_id, "party stays intact across acts");

        // Alpha sees Beta leave (0x0A) and receives no Act II load or reveal packets.
        let alpha_removed_beta = sent_a[before_a..].iter().any(|p| {
            p.len() == 6 && p[0] == 0x0A && p[1] == 0 && u32::from_le_bytes(p[2..6].try_into().unwrap()) == 2
        });
        assert!(alpha_removed_beta, "Alpha received 0x0A when Beta left Act I");
        assert!(!sent_a[before_a..].iter().any(|p| p[0] == 0x03), "Alpha must not receive LoadAct");
        assert!(
            !sent_a[before_a..].iter().any(|p| matches!(ServerMessage::decode(p), Ok(ServerMessage::RoomAdd(r)) if i32::from(r.area) == LUT_GHOLEIN)),
            "Alpha must not receive Act II RoomAdd"
        );

        // Same-level party XP isolation: Alpha's room level is Rogue Encampment (1), Beta's is Lut Gholein (40).
        let alpha_room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap() as u32;
        let beta_room = world.slots[1].as_ref().unwrap().walker.path.room.unwrap() as u32;
        assert_eq!(world.area.ai_ext().rooms.get(&alpha_room).map(|r| r.level), Some(TOWN_LEVEL));
        assert_eq!(world.area.ai_ext().rooms.get(&beta_room).map(|r| r.level), Some(LUT_GHOLEIN));

        // Clear Beta's cutscene and advance so Lut Gholein NPCs populate for Beta only.
        world.apply(peer_b, &[0x48]);
        for _ in 0..40 {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        }
        assert!(world.area.revealed_monster_of_class(1, 0xaf).is_some(), "Beta sees Act II Warriv");
        assert!(world.area.revealed_monster_of_class(0, 0xaf).is_none(), "Alpha in Act I must not see Act II Warriv");
        assert!(world.area.revealed_monster_of_class(0, WARRIV_ACT1).is_some(), "Alpha still sees Act I Warriv");

        // 3. Check the hostility cooldown before Beta takes the waypoint to Kurast Docks.
        assert!(world.enable_level_waypoint(1, DRY_HILLS));
        assert!(world.enable_level_waypoint(1, KURAST_DOCKTOWN));
        let (wp_route, _) = lut_gholein_waypoint_route(data_path, world.act_slot(1).start);
        for leg in &wp_route {
            let mut cmd = vec![0x03];
            cmd.extend_from_slice(&leg[0].to_le_bytes());
            cmd.extend_from_slice(&leg[1].to_le_bytes());
            world.apply(peer_b, &cmd);
            for _ in 0..80 {
                step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
                let pos = world.slots[1].as_ref().unwrap().walker.path.subtile();
                if (i32::from(pos[0]) - i32::from(leg[0])).abs() <= 2 && (i32::from(pos[1]) - i32::from(leg[1])).abs() <= 2 {
                    break;
                }
            }
        }
        let lut_wp_guid = world
            .act_slot(1)
            .world
            .objects
            .iter()
            .find(|o| o.shape.operate == crate::world::object_ops::operate::WAYPOINT && world.act_slot(1).world.rooms[o.room].level == LUT_GHOLEIN)
            .expect("Lut Gholein wp")
            .guid;

        // Beta declares hostility toward Alpha. The waypoint refuses travel with sound 0x13.
        let mut hostile_on = vec![0x5D, 4, 1];
        hostile_on.extend_from_slice(&1u32.to_le_bytes());
        world.apply(peer_b, &hostile_on);
        step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        let mut interact = vec![0x13];
        interact.extend_from_slice(&2u32.to_le_bytes());
        interact.extend_from_slice(&lut_wp_guid.to_le_bytes());
        world.apply(peer_b, &interact);
        for _ in 0..10 {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        }
        let before_refuse = sent_b.len();
        let mut take_a3 = vec![0x49];
        take_a3.extend_from_slice(&lut_wp_guid.to_le_bytes());
        take_a3.extend_from_slice(&(KURAST_DOCKTOWN as u32).to_le_bytes());
        world.apply(peer_b, &take_a3);
        for _ in 0..5 {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        }
        assert_eq!(world.client_act(1), 1, "hostile delay blocked cross-act 0x49");
        let got_refuse_sound = sent_b[before_refuse..].iter().any(|p| {
            p.len() == 8 && p[0] == 0x2C && u16::from_le_bytes([p[6], p[7]]) == SOUND_WAYPOINT_REFUSED
        });
        assert!(got_refuse_sound, "refused 0x49 sent sound 0x13");

        // Clear hostility and wait past 10 s hostile delay (255 frames), then take 0x49 -> Kurast Docks (Act III).
        let mut hostile_off = vec![0x5D, 4, 0];
        hostile_off.extend_from_slice(&1u32.to_le_bytes());
        world.apply(peer_b, &hostile_off);
        let wait_until = world.game.frame + 260;
        while world.game.frame < wait_until {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        }
        let before_a_a3 = sent_a.len();
        world.apply(peer_b, &interact);
        for _ in 0..15 {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        }
        let before_b_a3 = sent_b.len();
        world.apply(peer_b, &take_a3);
        let ready_a3 = (0..200).find(|_| {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
            let load = sent_b[before_b_a3..].iter().position(|p| p[0] == 0x03);
            load.is_some_and(|load| sent_b[before_b_a3 + load..].iter().any(|p| p.as_slice() == [0x04]))
        });
        assert!(ready_a3.is_some(), "Beta reached Act III Kurast Docks while Alpha stayed in Act I");
        assert_eq!(world.client_act(1), 2);
        assert_eq!(world.client_act(0), 0);
        assert_eq!(world.area.quests().unwrap().acts_loaded, [true, true, true, false, false]);
        assert!(!sent_a[before_a_a3..].iter().any(|p| p[0] == 0x03), "Alpha unaffected by Beta entering Act III");

        // 4. Beta returns to Lut Gholein with Meshif and Alpha joins via Warriv.
        world.apply(peer_b, &[0x48]);
        let beta_kd_pos = world.slots[1].as_ref().unwrap().walker.path.subtile().map(i32::from);
        let (meshif3_route, _) = town_bfs_route(data_path, 2, beta_kd_pos, |w| {
            let p = w
                .population
                .units
                .iter()
                .find(|u| u.kind == crate::preset_resources::act1_town::moor_border::room_population::MONSTER && u.class == 0x108)
                .expect("Meshif3")
                .position;
            ([p[0] - 0x10, p[1] - 0x10, p[0] + 0x10, p[1] + 0x10], p)
        });
        for leg in &meshif3_route {
            let mut cmd = vec![0x03];
            cmd.extend_from_slice(&leg[0].to_le_bytes());
            cmd.extend_from_slice(&leg[1].to_le_bytes());
            world.apply(peer_b, &cmd);
            for _ in 0..80 {
                step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
                let pos = world.slots[1].as_ref().unwrap().walker.path.subtile();
                if (i32::from(pos[0]) - i32::from(leg[0])).abs() <= 2 && (i32::from(pos[1]) - i32::from(leg[1])).abs() <= 2 {
                    break;
                }
            }
        }
        let meshif3 = (0..100)
            .find_map(|_| {
                step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
                world.area.revealed_monster_of_class(1, 0x108)
            })
            .expect("Meshif3 revealed to Beta");
        let before_b_back = sent_b.len();
        let mut back_menu = vec![0x38];
        back_menu.extend_from_slice(&0u32.to_le_bytes());
        back_menu.extend_from_slice(&meshif3.to_le_bytes());
        back_menu.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer_b, &back_menu);
        assert_eq!(world.client_act(1), 1, "Meshif returns to the resident act during the menu");
        let back_ready = (0..200).find(|_| {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
            let load = sent_b[before_b_back..].iter().position(|p| p[0] == 0x03);
            load.is_some_and(|load| sent_b[before_b_back + load..].iter().any(|p| p.as_slice() == [0x04]))
        });
        assert!(back_ready.is_some(), "Beta returned from Act III to Act II Lut Gholein");
        assert_eq!(world.client_act(1), 1);

        // Meshif drops Beta at the docks. Walk to the caravan so both players arrive in the same
        // room.
        world.apply(peer_b, &[0x48]);
        let beta_dock_pos = world.slots[1].as_ref().unwrap().walker.path.subtile().map(i32::from);
        let lut_start = world.act_slot(1).start;
        let (dock_to_start, _) = town_bfs_route(data_path, 1, beta_dock_pos, |_| {
            ([lut_start[0] - 8, lut_start[1] - 8, lut_start[0] + 8, lut_start[1] + 8], lut_start)
        });
        for leg in &dock_to_start {
            let mut cmd = vec![0x03];
            cmd.extend_from_slice(&leg[0].to_le_bytes());
            cmd.extend_from_slice(&leg[1].to_le_bytes());
            world.apply(peer_b, &cmd);
            for _ in 0..80 {
                step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
                let pos = world.slots[1].as_ref().unwrap().walker.path.subtile();
                if (i32::from(pos[0]) - i32::from(leg[0])).abs() <= 2 && (i32::from(pos[1]) - i32::from(leg[1])).abs() <= 2 {
                    break;
                }
            }
        }

        let before_a_join = sent_a.len();
        let before_b_join = sent_b.len();
        let mut alpha_menu = vec![0x38];
        alpha_menu.extend_from_slice(&0u32.to_le_bytes());
        alpha_menu.extend_from_slice(&warriv.to_le_bytes());
        alpha_menu.extend_from_slice(&0u32.to_le_bytes());
        world.apply(peer_a, &alpha_menu);
        let alpha_ready = (0..200).find(|_| {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
            let load = sent_a[before_a_join..].iter().position(|p| p[0] == 0x03);
            load.is_some_and(|load| sent_a[before_a_join + load..].iter().any(|p| p.as_slice() == [0x04]))
        });
        assert!(alpha_ready.is_some(), "Alpha warped to Act II Lut Gholein");
        assert_eq!(world.client_act(0), 1);
        assert_eq!(world.client_act(1), 1);
        for _ in 0..10 {
            step(&mut world, &mut sent_a, &mut sent_b, &mut frame);
        }
        let alpha_sees_beta = sent_a[before_a_join..].iter().any(|p| {
            matches!(ServerMessage::decode(p), Ok(ServerMessage::CreatePlayer(cp)) if cp.unit_id == 2)
        });
        let beta_sees_alpha = sent_b[before_b_join..].iter().any(|p| {
            matches!(ServerMessage::decode(p), Ok(ServerMessage::CreatePlayer(cp)) if cp.unit_id == 1)
        });
        assert!(alpha_sees_beta, "Alpha received 0x59 for Beta on reunion in Lut Gholein");
        assert!(beta_sees_alpha, "Beta received 0x59 for Alpha on reunion in Lut Gholein");
    }

    /// Alpha stays in the Rogue Encampment while Beta travels to Lut Gholein with Warriv and then
    /// to Harrogath. Both trips require a first build.
    struct TravelRun {
        sent_a: Vec<Vec<u8>>,
        sent_b: Vec<Vec<u8>>,
        /// Per travel: frames run while parked, the most thread CPU time one of them used, the
        /// longest of them (wall clock) and the wait.
        parked: Vec<(u32, std::time::Duration, std::time::Duration, std::time::Duration)>,
        /// `ActBuilds::loop_holds` at the end of the run.
        loop_holds: usize,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum TravelMode {
        /// Synchronous build in the frame loop.
        InLoop,
        /// Off-loop build; the test waits for it before the next frame, so the travel resumes
        /// where the in-loop build ran it.
        OffLoopWaited,
        /// Off-loop build; the frames run on while the travel is parked.
        OffLoopServing,
    }

    fn run_travel(data: &std::path::Path, mode: TravelMode) -> TravelRun {
        use std::time::{Duration, Instant};

        use crate::{quest::Request, world::generated::HARROGATH};

        let make_player = |guid: u32, name: &str| {
            let client = Client {
                guid,
                level: 10,
                char_name: name.as_bytes().to_vec(),
                unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
                party_id: crate::egress::frame::NO_PARTY,
                ..Client::default()
            };
            let mut quest_record = [0; 48];
            quest_record[ANDARIEL_WORD] = 1;
            let player = LivePlayer {
                native_items: None,
                client: client.clone(),
                strength: 30,
                dexterity: 20,
                vitality: 25,
                energy: 10,
                armor_class: 5,
                stat_points: 0,
                new_skills: 0,
                gold_bank: 0,
                saved_stats: Vec::new(),
                spoken: 0,
                intro2: 0,
                items: None,
                gold: 0,
                expansion: true,
                difficulty: 0,
                ladder: false,
                quest_record,
                hireling: None,
                act: 0,
                skills: Vec::new(),
                golem: None,
                hands: None,
                hotkeys: None,
                hireling_items: Vec::new(),
                waypoints: crate::world::object_ops::new_waypoints(),
                created: false,
                corpse: None,
            };
            (client, player)
        };
        let (alpha_client, alpha_player) = make_player(1, "TravelAlpha");
        let (beta_client, beta_player) = make_player(2, "TravelBeta");
        let peer_a = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        let peer_b = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &alpha_player, 1).unwrap();
        world.act_builds.in_loop = mode == TravelMode::InLoop;
        world.admit(peer_a, alpha_client, &alpha_player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.admit(peer_b, beta_client, &beta_player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.game.clients[1].connection_state = STATE_IN_GAME;
        let mut run = TravelRun { sent_a: Vec::new(), sent_b: Vec::new(), parked: Vec::new(), loop_holds: 0 };
        let mut frame = 1u32;
        let step = |world: &mut LiveWorld, run: &mut TravelRun, frame: &mut u32| {
            world.frame(*frame, BTreeMap::new()).unwrap();
            run.sent_a.extend(split(&world.flush(peer_a, false).concat()));
            run.sent_b.extend(split(&world.flush(peer_b, false).concat()));
            *frame += 1;
        };
        for _ in 0..40 {
            step(&mut world, &mut run, &mut frame);
        }
        let travels = [
            (1u8, vec![
                Request::Warp { client: 1, level: LUT_GHOLEIN, mode: 0, object: None },
                Request::EnableWaypoint { client: 1, level: LUT_GHOLEIN },
            ]),
            (4u8, vec![Request::InitLevel { client: 1, level: HARROGATH }]),
        ];
        for (act, requests) in travels {
            let deferred = requests.len() - 1;
            world.apply_quest_requests(requests).unwrap();
            if mode == TravelMode::InLoop {
                assert!(!world.travel_pending(1));
                assert_eq!(world.client_act(1), act, "the in-loop build travels at once");
            } else {
                assert!(world.travel_pending(1), "the travel to act {act} waits for its build");
                assert_eq!(world.pending_travel[0].requests.len(), deferred, "Beta's later requests wait behind the travel");
                assert_ne!(world.client_act(1), act);
                // A command of the parked client waits behind its travel as well.
                world.apply(peer_b, &[0x01, 0x10, 0x00, 0x10, 0x00]);
                assert_eq!(world.pending_travel[0].held.len(), 1);
                // Undo the deferred walk to keep the inputs identical to the synchronous run.
                world.pending_travel[0].held.clear();
            }
            match mode {
                TravelMode::InLoop => {}
                TravelMode::OffLoopWaited => {
                    let since = Instant::now();
                    while !world.act_ready(act) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    run.parked.push((0, Duration::ZERO, Duration::ZERO, since.elapsed()));
                }
                TravelMode::OffLoopServing => {
                    let since = Instant::now();
                    let (mut frames, mut longest, mut most_cpu) = (0, Duration::ZERO, Duration::ZERO);
                    let before_a = run.sent_a.len();
                    while world.travel_pending(1) {
                        let at = Instant::now();
                        let cpu_at = crate::frame_pacing::thread_cpu_millis();
                        step(&mut world, &mut run, &mut frame);
                        longest = longest.max(at.elapsed());
                        // Without a thread CPU clock the frame's wall time stands in.
                        let cpu = cpu_at
                            .zip(crate::frame_pacing::thread_cpu_millis())
                            .map_or(at.elapsed(), |(start, end)| Duration::from_millis(end.saturating_sub(start)));
                        most_cpu = most_cpu.max(cpu);
                        frames += 1;
                        assert!(since.elapsed() < Duration::from_secs(60), "act {act} never arrived");
                        // Pace the frames like the host loop (40 ms per frame).
                        std::thread::sleep(Duration::from_millis(40).saturating_sub(at.elapsed()));
                    }
                    assert!(run.sent_a.len() > before_a || frames > 0, "Alpha's frames ran while Beta was parked");
                    run.parked.push((frames, most_cpu, longest, since.elapsed()));
                }
            }
            for _ in 0..120 {
                step(&mut world, &mut run, &mut frame);
            }
            assert_eq!(world.client_act(1), act, "Beta reached act {act}");
            assert_eq!(world.client_act(0), 0, "Alpha stayed in Act I");
            assert_eq!(world.game.clients[1].connection_state, STATE_IN_GAME, "Beta finished loading act {act}");
        }
        let id = world.act_slot(1).world.waypoint_id(LUT_GHOLEIN).expect("Lut Gholein's waypoint id");
        assert!(check_waypoint(world.act_slot(1).world.waypoints(1).unwrap(), id), "the deferred EnableWaypoint ran");
        run.loop_holds = world.act_builds.loop_holds;
        run
    }

    fn first_difference(left: &[Vec<u8>], right: &[Vec<u8>]) -> Option<(usize, Option<Vec<u8>>, Option<Vec<u8>>)> {
        (0..left.len().max(right.len()))
            .find(|&at| left.get(at) != right.get(at))
            .map(|at| (at, left.get(at).cloned(), right.get(at).cloned()))
    }

    /// The off-loop build of Acts II and V is the act an in-loop build makes: with the travel
    /// resumed where the in-loop build ran it, both clients receive the same bytes through
    /// both travels and 120 frames in each new act (its population, AI and RNG streams).
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn off_loop_act_builds_match_the_in_loop_build() {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data = std::path::Path::new(&data);
        let reference = run_travel(data, TravelMode::InLoop);
        let off_loop = run_travel(data, TravelMode::OffLoopWaited);
        assert!(reference.sent_b.iter().any(|p| p[0] == 0x03), "the reference changes act");
        assert_eq!(
            first_difference(&reference.sent_a, &off_loop.sent_a),
            None,
            "Alpha's packets ({} reference, {} off-loop)",
            reference.sent_a.len(),
            off_loop.sent_a.len()
        );
        assert_eq!(
            first_difference(&reference.sent_b, &off_loop.sent_b),
            None,
            "Beta's packets ({} reference, {} off-loop)",
            reference.sent_b.len(),
            off_loop.sent_b.len()
        );
        eprintln!(
            "off-loop act builds: {} Alpha and {} Beta packets identical; builds waited {:?}",
            reference.sent_a.len(),
            reference.sent_b.len(),
            off_loop.parked.iter().map(|p| p.3).collect::<Vec<_>>()
        );
    }

    /// While Beta waits for Acts II and V, Alpha's frames continue and Beta stays in the old act.
    /// Travel hides rooms (0x08), sends state 5, 0x03 and 0x53, then reveals rooms (0x07). Alpha
    /// sees Beta leave Act I via 0x0A.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn parked_act_travel_keeps_the_frame_loop_serving() {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data = std::path::Path::new(&data);
        let reference = run_travel(data, TravelMode::InLoop);
        let serving = run_travel(data, TravelMode::OffLoopServing);
        // Frames must neither build nor wait for an act. Bound thread CPU time to 500 ms because
        // wall time includes scheduling delays on busy hosts.
        assert_eq!(serving.loop_holds, 0, "an act was built in, or waited for by, the frame loop");
        for (index, &(frames, most_cpu, longest, waited)) in serving.parked.iter().enumerate() {
            eprintln!("parked travel {index}: {frames} frames in {waited:?}, longest frame {longest:?}, most CPU in a frame {most_cpu:?}");
            assert!(frames > 0, "travel {index} parked over frames");
            assert!(most_cpu < Duration::from_millis(500), "travel {index}: a parked frame used {most_cpu:?} of CPU");
        }
        // Measure the travel burst from state 5 through the first reveal after 0x03.
        let bursts = |sent: &[Vec<u8>]| -> Vec<Vec<Vec<u8>>> {
            let mut out = Vec::new();
            for (at, packet) in sent.iter().enumerate() {
                if packet[0] == 0x03 {
                    assert_eq!(sent[at - 1], vec![0x05], "SendStateCommand(5) precedes the 0x03");
                    let end = at + sent[at..].iter().position(|p| p[0] == 0x07).expect("a reveal follows the 0x03");
                    out.push(sent[at - 1..=end].to_vec());
                }
            }
            out
        };
        let (want, got) = (bursts(&reference.sent_b), bursts(&serving.sent_b));
        assert_eq!(want.len(), 2);
        assert_eq!(want, got, "Beta's travel sequence");
        for sent in [&reference.sent_b, &serving.sent_b] {
            let load = sent.iter().position(|p| p[0] == 0x03).unwrap();
            let hide = sent[..load].iter().rposition(|p| p[0] == 0x08);
            assert!(hide.is_some_and(|hide| hide < load - 1), "the old rooms' 0x08 precede SendStateCommand(5)");
        }
        let remove_beta = |sent: &[Vec<u8>]| sent.iter().filter(|p| p.as_slice() == [0x0A, 0x00, 0x02, 0x00, 0x00, 0x00]).count();
        assert!(remove_beta(&reference.sent_a) > 0, "Alpha sees Beta leave in the reference");
        assert_eq!(remove_beta(&reference.sent_a), remove_beta(&serving.sent_a), "Alpha sees Beta leave once per travel");
    }

    /// A client that leaves while its travel waits for the act's build: the departure drops
    /// the travel, its deferred requests and commands, and frees the seat; the finished build
    /// stays for the next traveller, who enters the act without waiting.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn departure_during_a_parked_travel_frees_the_seat_and_keeps_the_build() {
        use crate::quest::Request;

        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data = std::path::Path::new(&data);
        let make = |guid: u32| {
            let client = Client {
                guid,
                level: 10,
                unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
                party_id: crate::egress::frame::NO_PARTY,
                ..Client::default()
            };
            let mut quest_record = [0; 48];
            quest_record[ANDARIEL_WORD] = 1;
            let player = LivePlayer {
                native_items: None,
                client: client.clone(),
                strength: 30,
                dexterity: 20,
                vitality: 25,
                energy: 10,
                armor_class: 5,
                stat_points: 0,
                new_skills: 0,
                gold_bank: 0,
                saved_stats: Vec::new(),
                spoken: 0,
                intro2: 0,
                items: None,
                gold: 0,
                expansion: true,
                difficulty: 0,
                ladder: false,
                quest_record,
                hireling: None,
                act: 0,
                skills: Vec::new(),
                golem: None,
                hands: None,
                hotkeys: None,
                hireling_items: Vec::new(),
                waypoints: crate::world::object_ops::new_waypoints(),
                created: false,
                corpse: None,
            };
            (client, player)
        };
        let (alpha_client, alpha_player) = make(1);
        let (beta_client, beta_player) = make(2);
        let peer_a = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        let peer_b = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &alpha_player, 1).unwrap();
        world.admit(peer_a, alpha_client, &alpha_player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.admit(peer_b, beta_client, &beta_player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world.game.clients[1].connection_state = STATE_IN_GAME;
        let mut frame = 1u32;
        for _ in 0..20 {
            world.frame(frame, BTreeMap::new()).unwrap();
            world.flush(peer_a, false);
            world.flush(peer_b, false);
            frame += 1;
        }
        world
            .apply_quest_requests(vec![
                Request::Warp { client: 1, level: LUT_GHOLEIN, mode: 0, object: None },
                Request::EnableWaypoint { client: 1, level: LUT_GHOLEIN },
            ])
            .unwrap();
        assert!(world.travel_pending(1));
        world.apply(peer_b, &[0x01, 0x10, 0x00, 0x10, 0x00]);
        world.remove(peer_b);
        assert!(world.pending_travel.is_empty(), "the departure dropped the parked travel");
        assert!(world.slots[1].is_none(), "the seat is free");
        world.wait_for_act_builds();
        for _ in 0..5 {
            world.frame(frame, BTreeMap::new()).unwrap();
            world.flush(peer_a, false);
            frame += 1;
        }
        assert!(world.acts[1].is_none(), "nobody entered Act II yet");
        assert!(world.act_ready(1), "the finished build waits for the next traveller");
        world.apply_quest_requests(vec![Request::Warp { client: 0, level: LUT_GHOLEIN, mode: 0, object: None }]).unwrap();
        assert!(!world.travel_pending(0), "the next traveller enters the built act at once");
        assert_eq!(world.client_act(0), 1);
        // The departed identity joins again on a new connection (client indices only grow).
        let (gamma_client, gamma_player) = make(3);
        let peer_c = Peer { identity: PeerIdentity(2), connection: ConnectionId(3) };
        world.admit(peer_c, gamma_client, &gamma_player, &[], None, &|_, _, _| Ok(())).unwrap();
        assert_eq!(world.index(peer_c), Some(2));
        assert!(world.slots[1].is_none());
    }

    fn travel_player(guid: u32) -> LivePlayer {
        let client = Client {
            guid,
            level: 10,
            unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
        let mut quest_record = [0; 48];
        quest_record[ANDARIEL_WORD] = 1;
        LivePlayer {
            native_items: None,
            client,
            strength: 30,
            dexterity: 20,
            vitality: 25,
            energy: 10,
            armor_class: 5,
            stat_points: 0,
            new_skills: 0,
            gold_bank: 0,
            saved_stats: Vec::new(),
            spoken: 0,
            intro2: 0,
            items: None,
            gold: 0,
            expansion: true,
            difficulty: 0,
            ladder: false,
            quest_record,
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: crate::world::object_ops::new_waypoints(),
            created: false,
            corpse: None,
        }
    }

    fn travel_game(in_loop: bool) -> (LiveWorld, Peer) {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let player = travel_player(1);
        let peer_a = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
        world.act_builds.in_loop = in_loop;
        world.admit(peer_a, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        for frame in 1..=20 {
            world.frame(frame, BTreeMap::new()).unwrap();
            world.flush(peer_a, false);
        }
        (world, peer_a)
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn act_travel_during_a_walk_enters_idle_on_the_next_movement_tick() {
        use super::{pmode, start_move};

        let (mut world, peer) = travel_game(true);
        let walker = &mut world.slots[0].as_mut().unwrap().walker;
        let [x, y] = walker.path.subtile();
        let nearby = [[x + 2, y], [x, y + 2], [x - 2, y], [x, y - 2]];
        assert!(nearby.into_iter().any(|at| start_move(walker, &mut world.area, &mut world.game, 0, pmode::WALK, at, None)));
        let target = walker.path.target;
        world.host_init_level(0, LUT_GHOLEIN, 0).unwrap();
        assert_eq!(world.client_act(0), 1);
        let path = &world.slots[0].as_ref().unwrap().walker.path;
        let landing = path.fixed;
        assert_eq!((path.target, path.points), (target, 0));
        assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_WALK));

        travel_frame(&mut world, peer);
        let walker = &world.slots[0].as_ref().unwrap().walker;
        assert_eq!((walker.path.fixed, walker.path.target), (landing, target));
        assert_eq!(walker.moving, None);
        assert_eq!(world.area.player_mode_mut(0).copied(), Some(pmode::TOWN_NEUTRAL));
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn act_waypoint_stops_the_route_and_preserves_speed_and_facing() {
        use super::{TravelStep, WaypointTravel, pmode, start_move};
        use crate::path::{FLAG_ACTIVE, FLAG_POINTS_OUTSIDE_ROOM, center};
        use crate::world::generated::TOWN_LEVEL;

        for (in_loop, mode) in [(true, pmode::RUN), (false, pmode::WALK)] {
            let (mut world, peer) = travel_game(in_loop);
            let walker = &mut world.slots[0].as_mut().unwrap().walker;
            assert_eq!(walker.path.velocity, 0x800, "fresh admission");
            assert_eq!(walker.path.flags & FLAG_POINTS_OUTSIDE_ROOM, 0);
            world.game.clients[0].unit.as_mut().unwrap().stamina = 100 << 8;
            let [x, y] = walker.path.subtile();
            let nearby = [[x + 2, y], [x, y + 2], [x - 2, y], [x, y - 2]];
            assert!(nearby.into_iter().any(|at| start_move(walker, &mut world.area, &mut world.game, 0, mode, at, None)));
            let before = walker.path.clone();
            assert_ne!(before.flags & FLAG_ACTIVE, 0);
            assert_ne!(before.velocity_xy, [0, 0]);

            let trip = WaypointTravel { level: LUT_GHOLEIN, spawn_kind: 0xd };
            if world.act_ready(1) {
                assert!(in_loop);
                world.finish_waypoint(0, trip).unwrap();
            } else {
                world.park_travel(0, 1, TravelStep::Waypoint(trip));
                world.wait_for_act_builds();
                assert_eq!(world.slots[0].as_ref().unwrap().walker.path, before);
                world.resume_parked_travel().unwrap();
            }

            assert_eq!(world.client_act(0), 1);
            let walker = &world.slots[0].as_ref().unwrap().walker;
            let path = &walker.path;
            let unit = world.game.clients[0].unit.unwrap();
            let at = [unit.position.0 as u16, unit.position.1 as u16];
            assert_eq!(path.fixed, center(at));
            assert_eq!(path.room.map(|r| r as u32), world.game.clients[0].unit_room);
            assert_eq!(path.room_next, None, "arrival from a detached room");
            assert_eq!(path.flags, (before.flags & !FLAG_ACTIVE) | FLAG_POINTS_OUTSIDE_ROOM);
            assert_eq!(walker.moving, None);
            assert_eq!((path.points, path.point_index, path.velocity_xy), (0, 0, [0, 0]));
            assert_eq!((path.velocity, path.max_velocity), (before.velocity, before.max_velocity));
            assert_eq!((path.direction, path.dir_vector), (before.direction, before.dir_vector));
            assert_eq!((path.prev_target, path.saved_target), (before.prev_target, before.saved_target));
            assert_eq!(path.save_coords, before.save_coords);
            assert_eq!(path.target, at, "the waypoint orders a walk to the landing subtile");
            assert_eq!(unit.path_sp1, Some(unit.position));

            // A plain act change has no waypoint walk to replace SP1.
            await_arrival(&mut world, peer, 1);
            world.host_init_level(0, TOWN_LEVEL, 0).unwrap();
            assert_eq!(world.client_act(0), 0);
            let path = &world.slots[0].as_ref().unwrap().walker.path;
            assert_eq!((path.target, path.velocity), (at, before.velocity));
            assert_eq!(world.game.clients[0].unit.unwrap().path_sp1, unit.path_sp1);
        }
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn local_waypoint_and_town_return_preserve_zero_speed_after_arrival() {
        use super::WaypointTravel;
        use crate::path::{FLAG_POINTS_OUTSIDE_ROOM, FLAG_ROOM_CHANGED};

        let (mut world, _) = travel_game(true);
        let path = &mut world.slots[0].as_mut().unwrap().walker.path;
        // Reaching the final route point clears scalar speed. Relocation keeps that zero.
        path.set_point(0, path.subtile());
        path.points = 1;
        assert!(path.advance_along_path_points(true, true));
        assert_eq!(path.velocity, 0);
        let town = path.room;
        world.finish_waypoint(0, WaypointTravel { level: 3, spawn_kind: 0 }).unwrap();
        let path = &world.slots[0].as_ref().unwrap().walker.path;
        assert_eq!(path.room_next, town);
        assert_eq!((path.velocity, path.point_index), (0, 0));
        assert_eq!(path.target, path.subtile());
        let plains = path.room;
        let sp1 = path.target;
        world.warp_to_start(0).unwrap();
        let path = &world.slots[0].as_ref().unwrap().walker.path;
        assert_eq!(path.room_next, plains);
        assert_eq!(path.flags & (FLAG_POINTS_OUTSIDE_ROOM | FLAG_ROOM_CHANGED), FLAG_POINTS_OUTSIDE_ROOM);
        assert_eq!((path.velocity, path.target), (0, sp1));
    }

    fn travel_frame(world: &mut LiveWorld, peer: Peer) {
        world.wait_for_act_builds();
        world.frame(world.game.frame + 1, BTreeMap::new()).unwrap();
        world.flush(peer, false);
    }

    fn await_arrival(world: &mut LiveWorld, peer: Peer, destination: u8) {
        for _ in 0..100 {
            travel_frame(world, peer);
            if world.client_act(0) == destination && world.game.clients[0].connection_state == STATE_IN_GAME {
                return;
            }
        }
        panic!("traveler did not enter act {destination}");
    }

    fn select_menu(world: &mut LiveWorld, peer: Peer, npc_id: u32, action: u32) {
        use d2_gs::d2gs_messages::{ClientMessage, c2s};
        world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action, npc_id, item_id: 0 }).encode());
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn tyrael_and_cain_apply_resident_travel_during_the_menu() {
        use crate::{
            quest::{get, qs, real},
            world::generated::{HARROGATH, PANDEMONIUM_FORTRESS},
        };
        use d2_gs::d2gs_messages::{ClientMessage, c2s};

        let (mut world, peer) = travel_game(false);
        world.host_init_level(0, PANDEMONIUM_FORTRESS, 0).unwrap();
        await_arrival(&mut world, peer, 3);
        world.ensure_act(4).unwrap();
        let q = world.area.quests_mut().unwrap();
        let player = q.player_by_client(0).unwrap();
        q.qset(player, real::TERRORS_END, qs::COMPLETED);
        let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
        let tyrael = world.spawn_quest_monster(0x16f, room, x + 3, y).unwrap();
        select_menu(&mut world, peer, tyrael, 0);
        let save = world.save_state(peer);
        assert_eq!(save.act, Some(4));
        assert!(get(&save.quests.unwrap().1, real::ABLE_ACT5, qs::COMPLETED));
        let waypoint = world.act_slot(4).world.waypoint_id(HARROGATH).unwrap();
        assert!(check_waypoint(&save.waypoints.unwrap().1, waypoint));
        assert!(world.is_cutscene_pending(0));
        await_arrival(&mut world, peer, 4);
        world.apply(peer, &ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode());

        let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
        let cain = world.spawn_quest_monster(0x208, room, x + 3, y).unwrap();
        select_menu(&mut world, peer, cain, 0);
        assert_eq!(world.save_state(peer).act, Some(3));
        assert!(!world.is_cutscene_pending(0));
    }

    const GHEED: i32 = 0x93;
    const FARA: i32 = 0xb2;

    fn stock(world: &mut LiveWorld, class: i32) -> Vec<u32> {
        world.npc.control.npc(class).unwrap().items.iter().map(|item| item.guid).collect()
    }

    fn open_store(world: &mut LiveWorld, peer: Peer, class: i32) -> Vec<u32> {
        let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
        let vendor = world.spawn_quest_monster(class, room, x + 3, y).unwrap();
        select_menu(world, peer, vendor, 1);
        let items = stock(world, class);
        assert!(!items.is_empty(), "vendor {class:#x} generated stock");
        items
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn warriv_round_trip_preserves_stock_until_a_same_act_town_exit() {
        use d2_gs::d2gs_messages::{ClientMessage, c2s};

        let (mut world, peer) = travel_game(false);
        let gheed = open_store(&mut world, peer, GHEED);
        for (class, destination) in [(WARRIV_ACT1, 1), (0xaf, 0)] {
            let warriv = (0..100)
                .find_map(|_| {
                    travel_frame(&mut world, peer);
                    world.area.revealed_monster_of_class(0, class)
                })
                .expect("Warriv by the caravan");
            select_menu(&mut world, peer, warriv, 0);
            if destination == 1 {
                assert!(world.travel_pending(0), "the first Act II visit waits for its build");
            }
            await_arrival(&mut world, peer, destination);
            assert_eq!(stock(&mut world, GHEED), gheed);
            assert!(!world.npc.control.npc(GHEED).unwrap().refill_pending);
            if destination == 1 {
                world.apply(peer, &ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode());
            }
        }

        // Leaving the same town for the Cold Plains empties it before the ordinary room check.
        world.host_init_level(0, 3, 0).unwrap();
        travel_frame(&mut world, peer);
        assert!(stock(&mut world, GHEED).is_empty());
        assert!(!world.npc.control.npc(GHEED).unwrap().store_filled);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn parked_waypoint_preserves_stock_with_an_observer_and_on_the_solo_return() {
        use super::{TravelStep, WaypointTravel};
        use crate::world::generated::TOWN_LEVEL;

        let (mut world, peer) = travel_game(false);
        let observer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
        let mut player = travel_player(2);
        player.client.char_name = b"Observer".to_vec();
        world.admit(observer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[1].connection_state = STATE_IN_GAME;
        travel_frame(&mut world, peer);
        let gheed = open_store(&mut world, peer, GHEED);
        assert!(!world.act_ready(1));
        world.park_travel(0, 1, TravelStep::Waypoint(WaypointTravel { level: LUT_GHOLEIN, spawn_kind: 0xd }));
        await_arrival(&mut world, peer, 1);
        assert_eq!(world.client_act(1), 0);
        assert_eq!(stock(&mut world, GHEED), gheed);
        let fara = open_store(&mut world, peer, FARA);
        world.finish_waypoint(0, WaypointTravel { level: TOWN_LEVEL, spawn_kind: 0xd }).unwrap();
        await_arrival(&mut world, peer, 0);
        assert_eq!(stock(&mut world, FARA), fara);
        assert_eq!(stock(&mut world, GHEED), gheed);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn failed_act_spawn_checks_the_occupied_town_and_keeps_its_level() {
        use crate::npc::store::REFILL_MILLIS;

        let (mut world, peer) = travel_game(true);
        let gheed = open_store(&mut world, peer, GHEED);
        // Make the occupied-town refill deadline expire before the next check.
        world.npc.control.npc(GHEED).unwrap().last_tick = 0;
        world.area.st.ai.history_tick_ms = Some(REFILL_MILLIS + 1);
        let room = world.game.clients[0].room;
        let error = world.warp_to_act(0, LUT_GHOLEIN, -1).unwrap_err();
        assert!(error.to_string().contains("spawn type"), "{error}");
        assert_eq!(world.game.clients[0].room, room);
        assert_eq!(world.client_act(0), 0);
        assert!(world.npc.control.npc(GHEED).unwrap().refill_pending);
        assert_eq!(stock(&mut world, GHEED), gheed);
        // A failed warp cannot consume the next actual departure from the Rogue Encampment.
        world.host_init_level(0, 3, 0).unwrap();
        travel_frame(&mut world, peer);
        assert!(stock(&mut world, GHEED).is_empty());
    }

    /// A quest timer can drain the request queue before the normal request pass.
    /// Lut Gholein's waypoint must still reach the save and every act, including acts loaded later.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn a_quest_timer_pass_leaves_the_travel_waypoint_to_the_players_record() {
        use crate::quest::{Request, session::take_requests};

        let (mut world, _) = travel_game(true);
        let id = world.act_slot(0).world.waypoint_id(LUT_GHOLEIN).expect("Lut Gholein's waypoint id");
        // Exercise the session queue independently of direct menu travel.
        let quests = world.area.quests_mut().expect("quest session");
        quests.request(Request::Warp { client: 0, level: LUT_GHOLEIN, mode: 0, object: None });
        quests.request(Request::EnableWaypoint { client: 0, level: LUT_GHOLEIN });
        // The quest-timer pass of the same frame takes the queue first.
        let act0 = &mut world.acts[0].as_mut().expect("Act I").world;
        crate::world::act45_live::process_quest_timers(act0, &mut world.area, &mut world.game, 0);
        let requests = world.area.quests_mut().map(take_requests).unwrap_or_default();
        assert!(
            requests.contains(&Request::EnableWaypoint { client: 0, level: LUT_GHOLEIN }),
            "the timer pass left EnableWaypoint for the host: {requests:?}"
        );
        world.apply_quest_requests(requests).unwrap();
        assert_eq!(world.client_act(0), 1, "the queued warp ran");
        assert!(check_waypoint(&world.waypoints[0], id), "the player's record holds Lut Gholein's waypoint");
        for act in [0u8, 1] {
            assert!(check_waypoint(world.act_slot(act).world.waypoints(0).unwrap(), id), "act {act} holds Lut Gholein's waypoint");
        }
    }

    /// Each join uses the saved act independently of other players. Invalid indices fall back to
    /// Act I. The spawn town's portal flag supplements the initial Rogue Encampment flag.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn joins_enter_the_saved_act_with_both_town_portal_flags() {
        use crate::world::generated::{KURAST_DOCKTOWN, TOWN_LEVEL};
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data = std::path::Path::new(&data);
        let make = |guid: u32, act: u8| {
            let client = Client {
                guid,
                unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
                party_id: crate::egress::frame::NO_PARTY,
                ..Client::default()
            };
            let player = LivePlayer {
                native_items: None,
                client: client.clone(),
                strength: 30,
                dexterity: 20,
                vitality: 25,
                energy: 10,
                armor_class: 5,
                stat_points: 0,
                new_skills: 0,
                gold_bank: 0,
                saved_stats: Vec::new(),
                spoken: 0,
                intro2: 0,
                items: None,
                gold: 0,
                expansion: true,
                difficulty: 0,
                ladder: false,
                // No quest completion: admission has no act-access rule.
                quest_record: [0; 48],
                hireling: None,
                act,
                skills: Vec::new(),
                golem: None,
                hands: None,
                hotkeys: None,
                hireling_items: Vec::new(),
                waypoints: crate::world::object_ops::new_waypoints(),
                created: false,
                corpse: None,
            };
            (client, player)
        };
        let peer = |id: u16| Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) };
        let (alpha_client, alpha) = make(1, 2);
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &alpha, 1).unwrap();
        world.admit(peer(1), alpha_client, &alpha, &[], None, &|_, _, _| Ok(())).unwrap();
        assert_eq!(world.client_act(0), 2, "an Act III save enters Act III");
        let flags = |world: &LiveWorld, level: i32| world.act_slot(0).world.portal_flag(level);
        let both = flags(&world, TOWN_LEVEL) | flags(&world, KURAST_DOCKTOWN);
        // Levels.txt identifies portal levels. The Rogue Encampment flag is always set.
        assert_ne!(flags(&world, TOWN_LEVEL), 0, "the Rogue Encampment has a portal flag");
        assert_eq!(world.portal_flags[0], both, "the Rogue Encampment and Kurast Docks flags");
        for slot in world.acts.iter().flatten() {
            assert_eq!(slot.world.portal_flags[0], both, "every act holds the joiner's flags");
        }
        // The seated player sits in Act III alone: an Act I save still enters Act I.
        let (beta_client, beta) = make(2, 0);
        world.admit(peer(2), beta_client, &beta, &[], None, &|_, _, _| Ok(())).unwrap();
        assert_eq!(world.client_act(1), 0, "an Act I save enters Act I beside an Act III player");
        assert_eq!(world.portal_flags[1], flags(&world, TOWN_LEVEL));
        // An act byte past Act V: Act I.
        let (gamma_client, gamma) = make(3, 5);
        world.admit(peer(3), gamma_client, &gamma, &[], None, &|_, _, _| Ok(())).unwrap();
        assert_eq!(world.client_act(2), 0, "act 5 enters Act I");
        assert!(world.act_resident_or_building(2) && world.act_resident_or_building(0));
        assert!(!world.act_resident_or_building(4), "no JoinAct reached Act V");
    }

    /// Each join draws once from the destination town's post-generation seed for a group-0 spawn
    /// (kinds 0 through 4). Existing players block occupied centers. The joiner gets the spawn
    /// reveal twice, then 0x15 and 0x7E privately. Creating an act consumes no extra player draws,
    /// and idle acts do not populate.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn joins_draw_their_town_spawn_and_send_the_placement_packets() {
        use crate::{
            seed::{
                Seed,
                streams::{GameRng, HostClock, UnitType},
            },
            world::generated::{LUT_GHOLEIN, TOWN_LEVEL},
        };
        use d2_gs::d2gs_messages::s2c;
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data = std::path::Path::new(&data);
        let make = |guid: u32, act: u8| {
            let client = Client {
                guid,
                unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
                party_id: crate::egress::frame::NO_PARTY,
                ..Client::default()
            };
            let player = LivePlayer {
                native_items: None,
                client: client.clone(),
                strength: 30,
                dexterity: 20,
                vitality: 25,
                energy: 10,
                armor_class: 5,
                stat_points: 0,
                new_skills: 0,
                gold_bank: 0,
                saved_stats: Vec::new(),
                spoken: 0,
                intro2: 0,
                items: None,
                gold: 0,
                expansion: true,
                difficulty: 0,
                ladder: false,
                quest_record: [0; 48],
                hireling: None,
                act,
                skills: Vec::new(),
                golem: None,
                hands: None,
                hotkeys: None,
                hireling_items: Vec::new(),
                waypoints: crate::world::object_ops::new_waypoints(),
                created: false,
                corpse: None,
            };
            (client, player)
        };
        let peer = |id: u16| Peer { identity: PeerIdentity(id), connection: ConnectionId(u64::from(id)) };
        let mut fails: Vec<String> = Vec::new();
        let unit_types = [UnitType::Player, UnitType::Monster, UnitType::Object, UnitType::Missile, UnitType::Item, UnitType::Tile];
        let guid_state = |world: &LiveWorld| unit_types.map(|unit_type| world.rng.guid_counter(unit_type));

        // The pre-draw town seed of each act and its group-0 spawn points, from the map word of
        // the game below (forced seed 1).
        let towns: Vec<(Seed, Vec<([i32; 2], i32)>)> = (0..2u8)
            .map(|act| {
                let (source, _) = super::act_source(&crate::data_source::DataRoot::legacy(data), true, 0, act, 1).unwrap();
                let points = source.town.plan.spawn_points.iter().map(|point| (point.tile, point.spawn_type)).collect();
                (source.town.plan.post_room_seed.clone(), points)
            })
            .collect();
        for (act, (_, points)) in towns.iter().enumerate() {
            let group0 = points.iter().filter(|(_, kind)| (0..=4).contains(kind)).count();
            eprintln!("act {act} town: {} spawn points, {group0} of group 0: {points:?}", points.len());
        }
        let mut expected: Vec<Seed> = towns.iter().map(|(seed, _)| seed.clone()).collect();
        let draw = |seed: &mut Seed, act: usize| -> [i32; 2] {
            let points = &towns[act].1;
            let matches: Vec<usize> = (0..points.len()).filter(|&i| (0..=4).contains(&points[i].1)).collect();
            let index = if matches.is_empty() { 0 } else { matches[seed.draw_below(matches.len() as i32) as usize] };
            points[index].0
        };

        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &make(1, 0).1, 1).unwrap();
        let fresh = GameRng::create(1, &mut HostClock);
        if world.rng.game().words() != fresh.game().words() || guid_state(&world) != unit_types.map(|unit_type| fresh.guid_counter(unit_type)) {
            fails.push(format!(
                "game creation moved the game seed or a GUID counter: {:?} {:?}, fresh {:?}",
                world.rng.game().words(),
                guid_state(&world),
                fresh.game().words()
            ));
        }
        if world.act_slot(0).world.town_level_seed != expected[0] {
            fails.push("Act I's town seed is not the rooms' seed before any join".into());
        }

        // (seat, act, guid): two joins into Act I, then two into Act II.
        let joins = [(1u16, 0u8, 1u32), (2, 0, 2), (3, 1, 3), (4, 1, 4)];
        let mut seated: Vec<(u16, u32)> = Vec::new();
        let mut placed: Vec<(u8, [i32; 2])> = Vec::new();
        for (seat, act, guid) in joins {
            let (client, player) = make(guid, act);
            let rng_before = world.rng.game().words();
            world.admit(peer(seat), client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
            let index = usize::from(seat - 1);
            let marker = draw(&mut expected[usize::from(act)], usize::from(act));
            for other in 0..2u8 {
                if let Some(slot) = world.acts[usize::from(other)].as_ref()
                    && slot.world.town_level_seed != expected[usize::from(other)]
                {
                    fails.push(format!("seat {seat} into act {act}: act {other}'s town seed is not one draw per join into it"));
                }
            }
            // Creating and linking a player each advance the game stream.
            eprintln!("seat {seat}: game seed {rng_before:08x?} -> {:08x?}", world.rng.game().words());
            let at = world.slots[index].as_ref().unwrap().walker.path.subtile().map(i32::from);
            let target = [marker[0] * 5 + 3, marker[1] * 5 + 3];
            eprintln!("seat {seat} act {act}: marker {marker:?} -> {at:?}");
            if (at[0] - target[0]).abs() > 4 || (at[1] - target[1]).abs() > 4 {
                fails.push(format!("seat {seat}: placed at {at:?}, the drawn marker's cell is {target:?}"));
            }
            let town = [TOWN_LEVEL, LUT_GHOLEIN][usize::from(act)];
            let sent = split(&world.flush(peer(seat), false).concat());
            let [x, y] = at.map(|v| v as u16);
            let warp = ServerMessage::Reassign(s2c::Reassign { unit_type: 0, unit_id: guid, x, y, reassign: 1 }).encode();
            let cofs = [0x7e, (x >> 8) as u8, y as u8, (y >> 8) as u8, 1];
            let ops: Vec<u8> = sent.iter().map(|frame| frame[0]).collect();
            match sent.iter().position(|frame| *frame == warp) {
                Some(w) => {
                    if sent.get(w + 1).map(Vec::as_slice) != Some(&cofs[..]) {
                        fails.push(format!("seat {seat}: the frame after the own 0x15 is {:02x?}, expected {cofs:02x?}", sent.get(w + 1)));
                    }
                    if ops[w..].contains(&0x07) {
                        fails.push(format!("seat {seat}: a 0x07 after the own 0x15: {ops:02x?}"));
                    }
                    let spawn_room = sent[..w]
                        .iter()
                        .filter(|frame| frame[0] == 0x07)
                        .filter_map(|frame| match ServerMessage::decode(frame) {
                            Ok(ServerMessage::RoomAdd(room)) => Some(room),
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    match spawn_room.first() {
                        Some(first) if i32::from(first.area) == town && spawn_room.iter().filter(|room| *room == first).count() == 2 => {
                            let [rx, ry] = [i32::from(first.x) * 5, i32::from(first.y) * 5];
                            if at[0] < rx || at[1] < ry {
                                fails.push(format!("seat {seat}: the first 0x07 {first:?} does not hold the spawn {at:?}"));
                            }
                        }
                        other => fails.push(format!("seat {seat}: the first 0x07 {other:?} is not the town spawn room sent twice: {spawn_room:?}")),
                    }
                }
                None => fails.push(format!("seat {seat}: no own 15 {warp:02x?} in {ops:02x?}")),
            }
            if ops.iter().filter(|&&op| op == 0x7e).count() != 1 {
                fails.push(format!("seat {seat}: {} 0x7E", ops.iter().filter(|&&op| op == 0x7e).count()));
            }
            for &(other, other_guid) in &seated {
                let theirs = split(&world.flush(peer(other), false).concat());
                if theirs.iter().any(|frame| frame[0] == 0x7e) {
                    fails.push(format!("seat {seat}'s join sent a 0x7E to seat {other}"));
                }
                if theirs.iter().any(|frame| frame[0] == 0x15 && frame[2..6] == guid.to_le_bytes()) {
                    fails.push(format!("seat {seat}'s join sent its 0x15 to seat {other} (guid {other_guid})"));
                }
            }
            world.game.clients[index].connection_state = STATE_IN_GAME;
            seated.push((seat, guid));
            // The player's center sets collision bit 0x1000, which the next spawn search avoids
            // with mask 0x1c09.
            if world.area.map().cell_at(at[0], at[1]).unwrap_or(0) & 0x1000 == 0 {
                fails.push(format!("seat {seat}: no COLLIDE_UNIT_RELATED at its centre {at:?}"));
            }
            if let Some(&(_, earlier)) = placed.iter().find(|&&(earlier_act, _)| earlier_act == act) {
                if earlier == at {
                    fails.push(format!("seat {seat}: placed on the earlier joiner's cell {at:?}"));
                }
            } else if at != target {
                fails.push(format!("seat {seat}: the first join into act {act} is at {at:?}, the free marker cell is {target:?}"));
            }
            placed.push((act, at));
        }
        // A rejoin of the same draws on the same seed lands on the same markers: the act
        // allocated during the third join drew once, not once per player then in the game.
        if world.act_slot(1).world.town_level_seed != expected[1] {
            fails.push("Act II's town seed after two joins".into());
        }

        // Idle Act I keeps its town seed and population. Populating Act II advances the shared game
        // stream, visible from both acts.
        let (solo_client, solo) = make(1, 1);
        let mut idle = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &solo, 1).unwrap();
        idle.admit(peer(1), solo_client, &solo, &[], None, &|_, _, _| Ok(())).unwrap();
        idle.game.clients[0].connection_state = STATE_IN_GAME;
        let act0 = |world: &LiveWorld| {
            let act = &world.act_slot(0).world;
            (act.population.units.len(), act.town_level_seed.words())
        };
        let before = act0(&idle);
        for frame in 1..=50 {
            idle.frame(frame, BTreeMap::new()).unwrap();
            idle.flush(peer(1), false);
        }
        if act0(&idle) != before {
            fails.push(format!("the idle Act I changed (units, town seed): {before:?} -> {:?}", act0(&idle)));
        }
        if !idle.act_slot(0).world.population.game_seed.same_stream(&idle.rng.share_game()) {
            fails.push("the idle Act I does not hold the game's one game stream".into());
        }
        assert!(fails.is_empty(), "{fails:#?}");
    }

    /// The joiner's first update sends alignment (0xA8), then level, strength and dexterity (0x1D)
    /// before the full changed-stat list. Only a load with item flag 0x200000 sends 0x48 before
    /// 0x04. Every join sends 0x48 afterward.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn joins_send_the_own_alignment_and_dispatched_stats_before_start_act() {
        let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
        let data = std::path::Path::new(&data);
        let changed: Vec<(u16, u32)> = vec![(0, 30), (1, 10), (2, 20), (3, 25), (12, 1)];
        let mut fails: Vec<String> = Vec::new();
        for items in [true, false] {
            let client = Client {
                guid: 1,
                level: 1,
                unit: Some(PlayerVitals { hitpoints: 400 << 8, max_life: 400 << 8, ..PlayerVitals::default() }),
                changed_stats: changed.clone(),
                refresh_inventory: items,
                party_id: crate::egress::frame::NO_PARTY,
                ..Client::default()
            };
            let player = LivePlayer {
                native_items: None,
                client: client.clone(),
                strength: 30,
                dexterity: 20,
                vitality: 25,
                energy: 10,
                armor_class: 5,
                stat_points: 0,
                new_skills: 0,
                gold_bank: 0,
                saved_stats: Vec::new(),
                spoken: 0,
                intro2: 0,
                items: None,
                gold: 0,
                expansion: true,
                difficulty: 0,
                ladder: false,
                quest_record: [0; 48],
                hireling: None,
                act: 0,
                skills: Vec::new(),
                golem: None,
                hands: None,
                hotkeys: None,
                hireling_items: Vec::new(),
                waypoints: crate::world::object_ops::new_waypoints(),
                created: false,
                corpse: None,
            };
            let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &player, 1).unwrap();
            let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
            world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
            let mut sent = split(&world.flush(peer, false).concat());
            for frame in 1..=20 {
                if sent.iter().any(|frame| frame.as_slice() == [0x04]) {
                    break;
                }
                world.wait_for_act_builds();
                world.frame(frame, BTreeMap::new()).unwrap();
                sent.extend(split(&world.flush(peer, false).concat()));
            }
            let case = if items { "with items" } else { "without items" };
            let Some(start) = sent.iter().position(|frame| frame.as_slice() == [0x04]) else {
                fails.push(format!("{case}: no 0x04 in 20 frames"));
                continue;
            };
            let alignment: &[u8] = &[0xa8, 0, 1, 0, 0, 0, 0x0b, 0x69, 0xac, 0xfc, 0x0f];
            let own: Vec<usize> = (0..sent.len()).filter(|&i| sent[i].as_slice() == alignment).collect();
            let trio: [&[u8]; 3] = [&[0x1d, 0x0c, 1], &[0x1d, 0, 30], &[0x1d, 2, 20]];
            let list: Vec<Vec<u8>> = changed.iter().map(|&(stat, value)| vec![0x1d, stat as u8, value as u8]).collect();
            match own.as_slice() {
                [a] if *a < start => {
                    let after: Vec<&[u8]> = sent[a + 1..].iter().take(3).map(Vec::as_slice).collect();
                    if after != trio {
                        fails.push(format!("{case}: after the own 0xA8 {after:02x?}, expected {trio:02x?}"));
                    }
                    let tail = &sent[a + 4..start];
                    if !tail.windows(list.len()).any(|w| w == list.as_slice()) {
                        fails.push(format!("{case}: no changed-stat list {list:02x?} between the trio and the 0x04"));
                    }
                }
                other => fails.push(format!("{case}: own alignment 0xA8 at {other:?}, the 0x04 at {start}")),
            }
            let before = sent[..start].last().map(|frame| frame[0]);
            if (before == Some(0x48)) != items {
                fails.push(format!("{case}: the frame before the 0x04 is {:02x?}", sent[..start].last()));
            }
            if sent.get(start + 1).map(|frame| frame[0]) != Some(0x48) {
                fails.push(format!("{case}: the frame after the 0x04 is {:02x?}", sent.get(start + 1)));
            }
            let ops: Vec<u8> = sent.iter().map(|frame| frame[0]).collect();
            eprintln!("{case}: {ops:02x?}");
        }
        assert!(fails.is_empty(), "{fails:#?}");
    }
}
