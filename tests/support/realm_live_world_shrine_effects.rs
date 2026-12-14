//! Visit wilderness waypoints in Acts II–V. Read each shrine ID from 0x51 and
//! look up its code in shrines.txt. At the first reachable neutral shrine of
//! the requested kind, the observer joins the actor to watch activation (0x0E).
//!
//! A Portal shrine (17) creates a town portal for the current act, with the
//! town level in its interaction byte. A Monster shrine (20) promotes an
//! eligible nearby monster. Its next update sends 0x57 to clients in view.
//!
//! Trap firings draw from the same random stream as shrine selection and
//! rearm after 15–49 frames, so time spent in trap levels can affect later stops.

use super::*;

const ACTOR: CharacterFixture = CharacterFixture {
    name: "ShrineActor",
    ..PRIMARY_CHARACTER
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "ShrineWatch",
    ..SECONDARY_CHARACTER
};

const WAYPOINT_NORMAL_BITS: usize = 643;
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
/// Around the Rogue Encampment campfire to the town waypoint (as `realm_live_world_barrel`).
const TOWN_WAYPOINT_STEPS: [[i32; 2]; 3] = [[4481, 4628], [4496, 4627], [4498, 4617]];
/// The tour: Act II, III, IV and V wilderness waypoints in this order.
const SHRINE_TOUR: [u8; 16] = [
    0x2a, 0x2b, 0x2c, 0x2e, // Dry Hills, Far Oasis, Lost City, Canyon of the Magi
    0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x53, // Spider Forest .. Travincal
    0x6a, 0x6b, // City of the Damned, River of Flame
    0x6f, 0x70, 0x75, // Frigid Highlands, Arreat Plateau, Frozen Tundra
];
/// Town level IDs for Acts I–V.
const TOWNS: [u8; 5] = [0x01, 0x28, 0x4b, 0x67, 0x6d];
struct ShrineRoute {
    seed: u32,
    levels: &'static [u8],
    want: Option<u8>,
    approach: &'static [[i32; 2]],
}

impl ShrineRoute {
    fn tour(seed: u32) -> Self {
        Self { seed, levels: &SHRINE_TOUR, want: None, approach: &[] }
    }
}

/// Go straight to the target waypoint so intervening trap timers cannot change
/// shrine selection. The approach cells lead around the River of Flame rocks
/// and through the opening south of the Upper Kurast waypoint.
const SHRINE_GAMES: [ShrineRoute; 2] = [
    ShrineRoute { seed: 64, levels: &[0x6b], want: Some(CODE_PORTAL), approach: &[[7787, 5910], [7779, 5907]] },
    ShrineRoute { seed: 428, levels: &[0x51], want: Some(CODE_MONSTER), approach: &[[5016, 2192], [5035, 2204]] },
];
const CODE_PORTAL: u8 = 17;
const CODE_MONSTER: u8 = 20;
const TOWN_PORTAL_CLASS: u16 = 0x3b;
const OPERATE_SHRINE: u8 = 2;
const OPERATE_WAYPOINT: u8 = 23;
/// The farthest a free-cell search moves a spawn point (subtiles).
const FREE_CELL_SEARCH: i32 = 0x32;
/// How far from its arrival cell the actor walks to a shrine (Chebyshev subtiles).
const SHRINE_REACH: i32 = 48;
const BUDGET: u32 = 300;

/// The exchanges the actor may spend walking to the shrine and operating it.
const APPROACH_BUDGET: u32 = 900;
/// The eight compass steps of a detour, and its length in subtiles.
const COMPASS: [[i32; 2]; 8] = [[1, 0], [1, 1], [0, 1], [-1, 1], [-1, 0], [-1, -1], [0, -1], [1, -1]];
const DETOUR: i32 = 12;
/// The exchanges a promoted monster may take to its next update link (its AI's next mode
/// change), which carries the 0x57.
const PROMOTION_BUDGET: u32 = 1500;

/// Beyond the 8x8 table, use twice the longer axis plus the shorter. Ignoring
/// unit sizes makes this distance estimate conservative.
fn interact_metric(a: [i32; 2], b: [i32; 2]) -> i32 {
    let (dx, dy) = ((a[0] - b[0]).abs(), (a[1] - b[1]).abs());
    dx.min(dy) + 2 * dx.max(dy)
}

/// `D2_SERVER_TEST_SHRINE_SURVEY=first-last`: one game per seed of the range in this launch,
/// each touring every waypoint and logging its shrines without operating any.
fn shrine_survey() -> Option<(u32, u32)> {
    let range = env::var("D2_SERVER_TEST_SHRINE_SURVEY").ok()?;
    let (first, last) = range.split_once('-').expect("first-last");
    Some((first.parse().expect("a u32 seed"), last.parse().expect("a u32 seed")))
}

/// The games of this launch: `SHRINE_GAMES`, or the one seed `D2_SERVER_TEST_SHRINE_SEED`
/// operating the first Portal or Monster shrine of its tour.
fn shrine_games() -> Vec<ShrineRoute> {
    match env::var("D2_SERVER_TEST_SHRINE_SEED") {
        Ok(seed) => vec![ShrineRoute::tour(seed.parse().expect("a u32 seed"))],
        Err(_) => Vec::from(SHRINE_GAMES),
    }
}

fn act_of_level(level: u8) -> usize {
    match level {
        0x00..=0x27 => 0,
        0x28..=0x4a => 1,
        0x4b..=0x66 => 2,
        0x67..=0x6c => 3,
        _ => 4,
    }
}

struct ShrineTables {
    /// levels.bin `Waypoint` (0xe4, stride 0x220) of the tour levels that have one.
    wp_ids: BTreeMap<u8, u8>,
    wp_classes: BTreeSet<u16>,
    shrine_classes: BTreeSet<u16>,
    /// shrines.bin `Code` (byte 0, stride 0xb8) by shrine id.
    shrine_codes: Vec<u8>,
}

fn shrine_tables(data: &Path) -> ShrineTables {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let objects = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(objects[..4].try_into().unwrap()) as usize;
    let operate = |class: usize| objects[4 + class * 0x1c0 + 0x1b3];
    let wp_classes = (0..count).filter(|&c| operate(c) == OPERATE_WAYPOINT).map(|c| c as u16).collect();
    let shrine_classes = (0..count).filter(|&c| operate(c) == OPERATE_SHRINE).map(|c| c as u16).collect();
    let levels = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let wp_ids = SHRINE_TOUR
        .into_iter()
        .filter_map(|level| {
            let id = levels[4 + usize::from(level) * 0x220 + 0xe4];
            (id != 0xff).then_some((level, id))
        })
        .collect();
    let shrines = archives.read(r"data\global\excel\shrines.bin").unwrap().unwrap().bytes;
    let rows = u32::from_le_bytes(shrines[..4].try_into().unwrap()) as usize;
    let shrine_codes = (0..rows).map(|row| shrines[4 + row * 0xb8]).collect();
    ShrineTables { wp_ids, wp_classes, shrine_classes, shrine_codes }
}

fn shrine_save(character: CharacterFixture, wp_ids: &BTreeMap<u8, u8>, tables: &ItemSaveTables) -> Vec<u8> {
    let mut save = live_save(character, ALPHA_STATS, &[], tables);
    assert_eq!(&save[633..635], b"WS");
    for &id in wp_ids.values() {
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    save
}

/// The two seats and every frame each read, with the exchange that carried it.
struct Pair {
    seats: [Seat; 2],
    logs: [Vec<(u32, Vec<u8>)>; 2],
}

impl Pair {
    /// One host frame for both seats (as `exchange`), logging the frames.
    fn step(&mut self) {
        for seat in &mut self.seats {
            seat.ping_sent = Instant::now();
            seat.send(&ADMISSION_PING);
        }
        for (seat, log) in self.seats.iter_mut().zip(&mut self.logs) {
            let before = seat.position();
            loop {
                let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
                log.push((seat.exchanges, frame.clone()));
                if seat.handle(&frame) {
                    break;
                }
            }
            seat.exchanges += 1;
            if seat.position() == before {
                seat.idle += 1;
            }
        }
    }

    /// Seat `who` operates its nearest waypoint and takes 0x49 to `dest` (retrying past the
    /// hostile delay's refusal sound 0x13); true once its reassign and a 0x07 of `dest` arrived.
    fn take_waypoint(&mut self, who: usize, wp_classes: &BTreeSet<u16>, dest: u8) -> bool {
        let guid = self.seats[who].guid.expect("guid");
        self.seats[who].order = None;
        for _ in 0..16 {
            let menus = self.seats[who].waypoint_menus.len();
            let mut menu = None;
            let mut walker = Walker::default();
            for attempt in 0..BUDGET {
                let seat = &mut self.seats[who];
                if let Some(&wp) = seat.waypoint_menus.get(menus) {
                    menu = Some(wp);
                    break;
                }
                let pos = seat.position().expect("placed");
                let wp = seat
                    .objects
                    .iter()
                    .filter(|(_, (class, _))| wp_classes.contains(class))
                    .min_by_key(|(_, (_, at))| distance(pos, *at))
                    .map(|(&guid, &(_, at))| (guid, at));
                if let Some((wp_guid, at)) = wp
                    && walker.step(seat, at, 4)
                    && attempt % 10 == 0
                {
                    seat.send(&interact_object(wp_guid));
                }
                self.step();
            }
            let Some(wp) = menu else { return false };
            let seat = &mut self.seats[who];
            let (reassigns, sounds, rooms) = (seat.reassigns.len(), seat.sounds.len(), self.logs[who].len());
            let mut take = vec![0x49];
            take.extend_from_slice(&wp.to_le_bytes());
            take.extend_from_slice(&u32::from(dest).to_le_bytes());
            seat.send(&take);
            for _ in 0..BUDGET {
                self.step();
                let seat = &self.seats[who];
                if seat.sounds[sounds..].contains(&(guid, SOUND_WAYPOINT_REFUSED)) {
                    break;
                }
                let arrived_room = self.logs[who][rooms..].iter().any(|(_, f)| {
                    matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == dest)
                });
                if seat.reassigns[reassigns..].iter().any(|r| r.0 == guid && r.2 == 1) && arrived_room {
                    self.seats[who].order = None;
                    return true;
                }
            }
            for _ in 0..30 {
                self.step();
            }
        }
        false
    }

    /// The frames of seat `who` from log index `from` with opcode `op`: (log index, exchange, frame).
    fn frames(&self, who: usize, from: usize, op: u8) -> Vec<(usize, u32, Vec<u8>)> {
        self.logs[who][from..]
            .iter()
            .enumerate()
            .filter(|(_, (_, f))| f.first() == Some(&op))
            .map(|(i, (at, f))| (from + i, *at, f.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code, reason = "class and shrine id are reported through Debug")]
struct Candidate {
    guid: u32,
    class: u16,
    at: [i32; 2],
    shrine_id: u8,
    code: u8,
}

/// The Neutral shrines in seat `who`'s view whose shrines.txt `Code` is wanted, nearest first.
fn candidates(seat: &Seat, tables: &ShrineTables, wanted: &BTreeSet<u8>) -> Vec<Candidate> {
    let Some(here) = seat.position() else { return Vec::new() };
    let mut found: Vec<Candidate> = seat
        .objects
        .iter()
        .filter(|(_, (class, _))| tables.shrine_classes.contains(class))
        .filter_map(|(&guid, &(class, at))| {
            let shrine_id = *seat.object_interact.get(&guid)?;
            let code = *tables.shrine_codes.get(usize::from(shrine_id))?;
            (seat.object_modes.get(&guid) == Some(&0) && wanted.contains(&code) && distance(here, at) <= SHRINE_REACH)
                .then_some(Candidate { guid, class, at, shrine_id, code })
        })
        .collect();
    found.sort_by_key(|c| (distance(here, c.at), c.guid));
    found
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_operates_portal_and_monster_shrines_outside_act1_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let items = item_tables(data_path);
    let tables = shrine_tables(data_path);
    assert_eq!(tables.shrine_codes.get(17).copied(), Some(CODE_PORTAL), "shrines.txt row 17 (Portal) Code");
    assert_eq!(tables.shrine_codes.get(20).copied(), Some(CODE_MONSTER), "shrines.txt row 20 (Monster) Code");
    match shrine_survey() {
        Some((first, last)) => {
            for seed in first..=last {
                let (tour, fails) = tour_seed(&data, &tables, &items, ShrineRoute::tour(seed), true);
                eprintln!("shrine_effects survey seed {seed}:\n{}\n{fails:?}", tour.join("\n"));
            }
        }
        None => {
            let mut fails = Vec::new();
            for route in shrine_games() {
                let seed = route.seed;
                let (_, game_fails) = tour_seed(&data, &tables, &items, route, false);
                fails.extend(game_fails.into_iter().map(|fail| format!("seed {seed}: {fail}")));
            }
            assert!(fails.is_empty(), "shrine_effects TCP failures:\n{}", fails.join("\n"));
        }
    }
}

/// One game of `seed`: the tour, then the operate of the first shrine of code `want` (either
/// Portal or Monster when `None`; none in a survey). Returns the tour log and the failures.
fn tour_seed(
    data: &std::ffi::OsStr,
    tables: &ShrineTables,
    items: &ItemSaveTables,
    route: ShrineRoute,
    survey: bool,
) -> (Vec<String>, Vec<String>) {
    let ShrineRoute { seed, levels, want, approach } = route;
    let dir = tempfile::tempdir().unwrap();
    let actor_path = dir.path().join("ShrineActor.d2s");
    let watcher_path = dir.path().join("ShrineWatch.d2s");
    fs::write(&actor_path, shrine_save(ACTOR, &tables.wp_ids, &items)).unwrap();
    fs::write(&watcher_path, shrine_save(WATCHER, &tables.wp_ids, &items)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&actor_path)
        .arg("--peer-save")
        .arg(&watcher_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(seed.to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut actor = Seat::new(ACTOR.name, ready_saved_character(address, false, false, ACTOR));
    actor.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut watcher = Seat::new(WATCHER.name, ready_saved_character(address, false, false, WATCHER));
    watcher.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut actor.wire);
    send_join_act(&mut watcher.wire);
    until_ready(&mut [&mut actor, &mut watcher]);
    // Act builds run while the seats wait: the long read timeout covers them.
    let mut pair = Pair { seats: [actor, watcher], logs: [Vec::new(), Vec::new()] };
    for _ in 0..8 {
        pair.step();
    }

    // Both seats to the town waypoint. The steps are cells of map seed 3's encampment; on
    // another map `take_waypoint` walks to the waypoint object itself.
    let on_map3 = pair.seats[0].position().is_some_and(|at| distance(at, TOWN_WAYPOINT_STEPS[0]) <= 16);
    for step in TOWN_WAYPOINT_STEPS.into_iter().filter(|_| on_map3) {
        for seat in &mut pair.seats {
            seat.order = None;
        }
        for _ in 0..BUDGET {
            let a = pair.seats[0].approach(step, 2);
            let w = pair.seats[1].approach(step, 3);
            if a && w {
                break;
            }
            pair.step();
        }
    }

    let mut fails = Vec::new();
    let mut tour_log = Vec::new();
    let mut wanted: BTreeSet<u8> = want.map_or_else(|| BTreeSet::from([CODE_PORTAL, CODE_MONSTER]), |code| BTreeSet::from([code]));
    let mut operated: Vec<(u8, Candidate)> = Vec::new();
    let mut entered_town = None;
    for &level in levels {
        if wanted.is_empty() || entered_town.is_some() {
            break;
        }
        if !tables.wp_ids.contains_key(&level) {
            tour_log.push(format!("{level:#x}: no waypoint"));
            continue;
        }
        if !pair.take_waypoint(0, &tables.wp_classes, level) {
            tour_log.push(format!("{level:#x}: actor 0x49 did not arrive ({})", pair.seats[0].summary()));
            continue;
        }
        for _ in 0..12 {
            pair.step();
        }
        let shrines: Vec<(u32, u8, Option<u8>, [i32; 2], Option<i32>)> = pair.seats[0]
            .objects
            .iter()
            .filter(|(_, (class, _))| tables.shrine_classes.contains(class))
            .map(|(&g, &(_, at))| {
                let id = pair.seats[0].object_interact.get(&g).copied().unwrap_or(0);
                let reach = pair.seats[0].position().map(|here| distance(here, at));
                (g, id, tables.shrine_codes.get(usize::from(id)).copied(), at, reach)
            })
            .collect();
        tour_log.push(format!("{level:#x}: at {:?}, shrines (guid, id, code, at, reach) {shrines:?}", pair.seats[0].position()));
        if survey {
            continue;
        }
        let found = candidates(&pair.seats[0], &tables, &wanted);
        let Some(&shrine) = found.first() else { continue };

        // The observer takes the same waypoint: it arrives where the actor's arrival already
        // activated the rooms.
        if !pair.take_waypoint(1, &tables.wp_classes, level) {
            fails.push(format!("{level:#x}: watcher 0x49 did not arrive ({})", pair.seats[1].summary()));
            break;
        }
        for _ in 0..8 {
            pair.step();
        }
        if !pair.seats[1].objects.contains_key(&shrine.guid) {
            fails.push(format!("{level:#x}: watcher has no 0x51 of shrine {}", shrine.guid));
        }

        // Interacting with the shrine starts the walk to it.
        let from = [pair.logs[0].len(), pair.logs[1].len()];
        let states_from = pair.seats[0].object_state_frames.len();
        pair.seats[0].order = None;
        let mut operated_at = None;
        let mut detour: Option<[i32; 2]> = None;
        let mut detours = 0usize;
        let mut path = approach;
        for step in 0..APPROACH_BUDGET {
            if let Some(&next) = path.first() {
                if !pair.seats[0].approach(next, 2) {
                    pair.step();
                    if pair.seats[0].dead() {
                        break;
                    }
                    continue;
                }
                path = &path[1..];
                pair.seats[0].order = None;
                if !path.is_empty() {
                    continue;
                }
            }
            // A run order that stalls at an obstacle (the player stands still) is followed by a
            // detour: a run of DETOUR subtiles in the next compass direction, ordered by
            // closeness to the shrine's bearing, then the direct run again. The interact goes
            // out within 0x32 units, measured as twice the longer axis plus the shorter.
            let here = pair.seats[0].position().expect("placed");
            if step % 40 == 0 {
                eprintln!("shrine_effects: approach step {step}, actor {here:?}, idle {}, detour {detour:?}", pair.seats[0].idle);
            }
            let in_reach = interact_metric(here, shrine.at) <= 0x32 - 8;
            let goal = detour.unwrap_or(shrine.at);
            let near = pair.seats[0].approach(goal, 2);
            if detour.is_some() && (near || pair.seats[0].idle >= 6) {
                detour = None;
                pair.seats[0].order = None;
            } else if detour.is_none() && !in_reach && pair.seats[0].idle >= 6 {
                let bearing = [shrine.at[0] - here[0], shrine.at[1] - here[1]];
                let mut compass = COMPASS;
                compass.sort_by_key(|d| -(d[0] * bearing[0] + d[1] * bearing[1]) * 1000 / (d[0].abs() + d[1].abs()));
                let d = compass[1 + detours % (compass.len() - 1)];
                detours += 1;
                detour = Some([here[0] + d[0] * DETOUR, here[1] + d[1] * DETOUR]);
                pair.seats[0].order = None;
            }
            let near = detour.is_none() && near;
            if (near || in_reach) && (step % 10 == 0 || pair.seats[0].idle >= 3) {
                pair.seats[0].send(&interact_object(shrine.guid));
            }
            pair.step();
            if let Some(&(_, mode, at)) =
                pair.seats[0].object_state_frames[states_from..].iter().find(|&&(g, _, _)| g == shrine.guid)
            {
                operated_at = Some((mode, at));
                break;
            }
            if pair.seats[0].dead() {
                break;
            }
        }
        let Some((mode, at)) = operated_at else {
            fails.push(format!(
                "{level:#x}: shrine {shrine:?} never answered the operate (actor {:?}, dead {})",
                pair.seats[0].position(),
                pair.seats[0].dead()
            ));
            break;
        };
        if mode != 1 {
            fails.push(format!("{level:#x}: shrine {} 0x0E mode {mode}, expected 1 (ChangeAnimMode(1))", shrine.guid));
        }
        for _ in 0..12 {
            pair.step();
        }
        wanted.remove(&shrine.code);
        operated.push((level, shrine));
        let town = TOWNS[act_of_level(level)];
        let actor_at = pair.seats[0].position().expect("placed");
        eprintln!("shrine_effects: {level:#x} operated {shrine:?} at exchange {at}, actor at {actor_at:?}, town {town:#x}");

        // Both seats: exactly one 0x0E of the shrine (mode 1), in one exchange.
        let mut shrine_frames = [None, None];
        for who in 0..2 {
            let states: Vec<(usize, u32, Vec<u8>)> = pair
                .frames(who, from[who], 0x0E)
                .into_iter()
                .filter(|(_, _, f)| f.len() == 12 && u32::from(f[1]) == 2 && u32::from_le_bytes(f[2..6].try_into().unwrap()) == shrine.guid)
                .collect();
            let modes: Vec<u32> = states.iter().map(|(_, _, f)| u32::from_le_bytes(f[8..12].try_into().unwrap())).collect();
            if modes != [1] {
                fails.push(format!("{}: shrine {} 0x0E modes {modes:?}, expected [1]", pair.seats[who].name, shrine.guid));
            }
            shrine_frames[who] = states.first().map(|(i, x, _)| (*i, *x));
        }

        match shrine.code {
            CODE_PORTAL => {
                // Both seats: one new field town portal (0x51 class 0x3b) whose interact type
                // is the act's town, near the actor, in the shrine's exchange, and in the same
                // order against the shrine's 0x0E on both seats. The portal stands 5 subtiles on
                // from a free cell beside the actor, and each of the two free-cell searches
                // (the shrine's, then the spawn's field search) may move it up to
                // `FREE_CELL_SEARCH` subtiles where the ground is blocked.
                let mut portal = None;
                let mut orders = Vec::new();
                for who in 0..2 {
                    let portals: Vec<(usize, u32, Vec<u8>)> = pair
                        .frames(who, from[who], 0x51)
                        .into_iter()
                        .filter(|(_, _, f)| f.len() == 14 && u16::from_le_bytes([f[6], f[7]]) == TOWN_PORTAL_CLASS)
                        .collect();
                    let [(index, exchange, frame)] = portals.as_slice() else {
                        fails.push(format!("{}: field portal 0x51 frames {portals:02x?}, expected one", pair.seats[who].name));
                        continue;
                    };
                    let guid = u32::from_le_bytes(frame[2..6].try_into().unwrap());
                    let at = [i32::from(u16::from_le_bytes([frame[8], frame[9]])), i32::from(u16::from_le_bytes([frame[10], frame[11]]))];
                    if frame[13] != town {
                        fails.push(format!("{}: field portal interact {:#x}, expected the town {town:#x}", pair.seats[who].name, frame[13]));
                    }
                    if distance(at, actor_at) > 2 * FREE_CELL_SEARCH + 5 {
                        fails.push(format!("{}: field portal at {at:?}, actor at {actor_at:?}", pair.seats[who].name));
                    }
                    if let Some((shrine_index, shrine_exchange)) = shrine_frames[who] {
                        if shrine_exchange != *exchange {
                            fails.push(format!(
                                "{}: shrine 0x0E in exchange {shrine_exchange}, portal 0x51 in {exchange}",
                                pair.seats[who].name
                            ));
                        }
                        orders.push(shrine_index < *index);
                    }
                    match portal {
                        None => portal = Some((guid, at)),
                        Some((g, _)) if g != guid => {
                            fails.push(format!("actor portal {g} != watcher portal {guid}"));
                        }
                        Some(_) => {}
                    }
                }
                if orders.len() == 2 && orders[0] != orders[1] {
                    fails.push(format!("shrine 0x0E before portal 0x51: actor {}, watcher {}", orders[0], orders[1]));
                }
                eprintln!("shrine_effects: portal {portal:?}, shrine 0x0E before portal 0x51: {orders:?}");

                // The actor takes the portal: it arrives in the act's town.
                if let Some((guid, at)) = portal {
                    let (reassigns, rooms) = (pair.seats[0].reassigns.len(), pair.logs[0].len());
                    let me = pair.seats[0].guid.expect("guid");
                    pair.seats[0].order = None;
                    for step in 0..BUDGET {
                        let near = pair.seats[0].approach(at, 3);
                        let in_reach = pair.seats[0].position().is_some_and(|here| interact_metric(here, at) <= 0x32 - 8);
                        if (near || in_reach) && step % 10 == 0 {
                            pair.seats[0].send(&interact_object(guid));
                        }
                        pair.step();
                        let in_town = pair.logs[0][rooms..].iter().any(|(_, f)| {
                            matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == town)
                        });
                        if in_town && pair.seats[0].reassigns[reassigns..].iter().any(|r| r.0 == me && r.2 == 1) {
                            entered_town = Some(town);
                            break;
                        }
                    }
                    if entered_town.is_none() {
                        fails.push(format!("actor did not arrive in town {town:#x} through portal {guid}: {}", pair.seats[0].summary()));
                    }
                }
            }
            _ => {
                // Promotion marks the monster for a single 0x57 on its next update, often
                // triggered by a mode change. Clearing the flag at frame end prevents a
                // repeat. Both clients should see identical bytes if the monster is in view.
                let promotions_of = |pair: &Pair| -> Vec<Vec<Vec<u8>>> {
                    (0..2)
                        .map(|who| {
                            pair.frames(who, from[who], 0x57).into_iter().filter(|(_, _, f)| f.len() == 14).map(|(_, _, f)| f).collect()
                        })
                        .collect()
                };
                // Eligibility depends on the monster's mode at activation. A distant idle
                // monster may have no update queued, so both players approach known monsters
                // in order of distance from the shrine to wake them in shared view.
                let mut visit: Vec<(i32, u32)> =
                    pair.seats[0].monsters.iter().filter(|(_, m)| m.alive).map(|(&g, m)| (distance(m.at, shrine.at), g)).collect();
                visit.sort();
                let mut visit = visit.into_iter().map(|(_, g)| g);
                let mut current = visit.next();
                let mut since = 0;
                pair.seats[0].order = None;
                for _ in 0..PROMOTION_BUDGET {
                    if !promotions_of(&pair)[0].is_empty() {
                        break;
                    }
                    let goal = current.and_then(|g| pair.seats[0].monsters.get(&g)).filter(|m| m.alive).map(|m| m.at);
                    match goal {
                        Some(at) if since < 120 => {
                            if pair.seats[0].approach(at, 4) {
                                since = 120;
                            }
                        }
                        _ => {
                            current = visit.next();
                            since = 0;
                            pair.seats[0].order = None;
                        }
                    }
                    since += 1;
                    if let Some(here) = pair.seats[0].position() {
                        pair.seats[1].approach(here, 5);
                    }
                    pair.step();
                }
                for _ in 0..12 {
                    pair.step();
                }
                let promotions = promotions_of(&pair);
                eprintln!("shrine_effects: monster shrine 0x57 actor {:02x?}, watcher {:02x?}", promotions[0], promotions[1]);
                match promotions[0].as_slice() {
                    [frame] => {
                        let guid = u32::from_le_bytes(frame[1..5].try_into().unwrap());
                        if frame[5] != 1 {
                            fails.push(format!("0x57 flag {}, expected 1", frame[5]));
                        }
                        if !pair.seats[0].monsters.contains_key(&guid) {
                            fails.push(format!("actor: 0x57 of unknown monster {guid}"));
                        }
                        // The observer gets the frame only when the monster's room is in its view
                        // at the send (it trails the actor, and its monster map keeps units that
                        // left its view): none, or the identical frame, never another 0x57.
                        if !(promotions[1].is_empty() || promotions[1] == promotions[0]) {
                            fails.push(format!("watcher 0x57 {:02x?}, actor {:02x?}", promotions[1], promotions[0]));
                        }
                    }
                    [] => {
                        // No eligible monster was found. Report this case without asserting it
                        // because the clients cannot see every monster's current mode.
                        eprintln!("shrine_effects: monster shrine promoted none (monsters {:?})", pair.seats[0].monsters);
                        wanted.insert(CODE_MONSTER);
                        operated.pop();
                        operated.push((level, Candidate { code: 0, ..shrine }));
                    }
                    more => fails.push(format!("{} 0x57 after one Monster shrine", more.len())),
                }
            }
        }
    }

    eprintln!("shrine_effects seed {}: tour\n{}", seed, tour_log.join("\n"));
    eprintln!("shrine_effects: operated {operated:?}, entered town {entered_town:?}");
    let reached = operated.iter().any(|(_, c)| c.code != 0 && want.is_none_or(|code| c.code == code));
    if !survey && !reached {
        fails.push(format!("no wanted shrine ({want:?}) operated on seed {seed} (tour {tour_log:?})"));
    }

    let [mut actor, mut watcher] = pair.seats;
    leave(&mut watcher);
    leave(&mut actor);
    stop(server, "shrine_effects live world");
    (tour_log, fails)
}
