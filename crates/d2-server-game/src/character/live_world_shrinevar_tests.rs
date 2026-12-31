//! Shrine types draw from one object stream shared across acts. Compare a waypoint tour through
//! Acts II to V while a second player idles in town. A background build that delays travel by
//! several frames must match a synchronous game that delays the waypoint command by the same number
//! of frames.

use std::{
    collections::BTreeMap,
    sync::mpsc,
    time::{Duration, Instant},
};

use crate::{
    egress::{
        frame::{Client, STATE_IN_GAME},
        vitals::PlayerVitals,
    },
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    seed::streams::UnitType,
};

use super::{
    super::{LivePlayer, LiveWorld},
    ActBuild, TravelStep,
};
use crate::{
    quest::act_of_level,
    world::object_ops::WaypointTravel,
};

/// Wilderness waypoint tour through Acts II to V.
const TOUR: [i32; 16] = [
    0x2a, 0x2b, 0x2c, 0x2e, // Dry Hills, Far Oasis, Lost City, Canyon of the Magi
    0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x53, // Spider Forest .. Travincal
    0x6a, 0x6b, // City of the Damned, River of Flame
    0x6f, 0x70, 0x75, // Frigid Highlands, Arreat Plateau, Frozen Tundra
];
const TRAVINCAL: i32 = 0x53;
/// Levels that use waypoint spawn type 0x0D.
const KIND_D_LEVELS: [i32; 11] = [1, 40, 75, 103, 109, 46, 74, 133, 134, 135, 136];
/// Frames between two arrivals (the TCP tour reads its view 12 exchanges after an arrival).
const DWELL: u32 = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Timing {
    /// Build synchronously in the frame loop.
    InLoop,
    /// Off-loop build, waited for before the next frame.
    Waited,
    /// Every act built off the loop before the tour starts.
    Prebuilt,
    /// The travel stays parked for this many frames after its build finished.
    Held(u32),
    /// Paced frames run while the build is in flight (as the TCP host).
    Serving,
}

/// One arrival: the level, its objects in creation order and the game-wide state after the
/// dwell frames.
#[derive(Clone, Debug, PartialEq)]
struct Arrival {
    level: i32,
    /// Objects in creation order as (GUID, class, position, shrine ID, shrine code).
    objects: Vec<(u32, i32, [i32; 2], u8, u8)>,
    /// Per resident act: `(act, game seed, object-control seed)`.
    streams: Vec<(u8, (u32, u32), (u32, u32))>,
    /// The shared GUID counters of monsters and objects.
    guids: (u32, u32),
}

struct Run {
    arrivals: Vec<Arrival>,
    /// Per parked travel: its level and the frames it spent parked.
    parked: BTreeMap<i32, u32>,
}

fn player(guid: u32, name: &str) -> (Client, LivePlayer) {
    let client = Client {
        guid,
        level: 30,
        char_name: name.as_bytes().to_vec(),
        unit: Some(PlayerVitals { hitpoints: 4000 << 8, max_life: 4000 << 8, ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    // Every waypoint enabled (the TCP saves set the tour's bits).
    let mut waypoints = crate::world::object_ops::new_waypoints();
    for word in &mut waypoints[1..] {
        *word = 0xffff;
    }
    let mut quest_record = [0; 48];
    // Sisters to the Slaughter completed (Act II access through the save is not checked by
    // the waypoint, but keeps the quest state ordinary).
    quest_record[6] = 1;
    let player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 60,
        dexterity: 40,
        vitality: 60,
        energy: 20,
        armor_class: 50,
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
        waypoints,
        created: false,
        corpse: None,
    };
    (client, player)
}

/// After waypoint validation, defer travel only if the destination act is still loading.
fn take_waypoint(world: &mut LiveWorld, client: usize, level: i32) -> bool {
    let travel = WaypointTravel { level, spawn_kind: if KIND_D_LEVELS.contains(&level) { 0xd } else { 0 } };
    let act = world.client_act(client);
    let dest = act_of_level(level);
    if dest != act && !world.act_ready(dest) {
        world.park_travel(client, dest, TravelStep::Waypoint(travel));
        return true;
    }
    world.finish_waypoint(client, travel).expect("0x49 travel");
    false
}

fn snapshot(world: &LiveWorld, level: i32) -> Arrival {
    let act = act_of_level(level);
    let slot = world.act_slot(act);
    let objects = slot
        .world
        .objects
        .iter()
        .filter(|object| slot.world.rooms.get(object.room).is_some_and(|room| room.level == level))
        .map(|object| (object.guid, object.class, object.position, object.shrine, object.shrine_code))
        .collect();
    let streams = world
        .acts
        .iter()
        .flatten()
        .map(|slot| (slot.act, slot.world.population.game_seed.words(), slot.world.population.control.words()))
        .collect();
    let guids = (world.shared_guids.last(UnitType::Monster), world.shared_guids.last(UnitType::Object));
    Arrival { level, objects, streams, guids }
}

/// Run a tour with the given seed and build timing. Delay each waypoint request by the
/// corresponding wait in the synchronous comparison.
fn run(data: &std::path::Path, seed: u32, timing: Timing, delays: &BTreeMap<i32, u32>) -> Run {
    let (actor_client, actor) = player(1, "ShrineVarActor");
    let (watch_client, watcher) = player(2, "ShrineVarWatch");
    let peer_a = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let peer_b = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &actor, seed).unwrap();
    world.act_builds.in_loop = timing == Timing::InLoop;
    world.admit(peer_a, actor_client, &actor, &[], None, &|_, _, _| Ok(())).unwrap();
    world.admit(peer_b, watch_client, &watcher, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.game.clients[1].connection_state = STATE_IN_GAME;
    let mut frame = 1u32;
    let step = |world: &mut LiveWorld, frame: &mut u32| {
        world.frame(*frame, BTreeMap::new()).unwrap();
        world.flush(peer_a, false);
        world.flush(peer_b, false);
        *frame += 1;
    };
    if timing == Timing::Prebuilt {
        for act in 1..5 {
            world.act_ready(act);
        }
        world.wait_for_act_builds();
    }
    for _ in 0..40 {
        step(&mut world, &mut frame);
    }
    let mut out = Run { arrivals: Vec::new(), parked: BTreeMap::new() };
    for level in TOUR {
        let dest = act_of_level(level);
        for _ in 0..delays.get(&level).copied().unwrap_or(0) {
            step(&mut world, &mut frame);
        }
        // The frames that run after the travel before the snapshot.
        let mut dwell = DWELL;
        if take_waypoint(&mut world, 0, level) {
            let since = Instant::now();
            // The frames that ran entirely before the parked travel resumed.
            let mut frames = 0;
            match timing {
                Timing::InLoop | Timing::Prebuilt => panic!("{timing:?} parked a travel to act {dest}"),
                Timing::Waited => world.wait_for_act_builds(),
                Timing::Held(hold) => {
                    world.wait_for_act_builds();
                    let built = match world.act_builds.builds[usize::from(dest)].take() {
                        Some(ActBuild::Ready(built)) => built,
                        _ => panic!("act {dest} has no finished build"),
                    };
                    let (sender, result) = mpsc::channel();
                    world.act_builds.builds[usize::from(dest)] = Some(ActBuild::Building { since, result });
                    for _ in 0..hold {
                        step(&mut world, &mut frame);
                        frames += 1;
                    }
                    assert!(world.travel_pending(0), "the held travel stays parked");
                    sender.send(built).unwrap();
                }
                Timing::Serving => {
                    while world.travel_pending(0) {
                        let at = Instant::now();
                        step(&mut world, &mut frame);
                        if world.travel_pending(0) {
                            frames += 1;
                        } else {
                            // The travel resumed at the start of this frame (frame start runs
                            // `resume_parked_travel`): it is the first frame after the travel.
                            dwell -= 1;
                        }
                        assert!(since.elapsed() < Duration::from_secs(120), "act {dest} never arrived");
                        std::thread::sleep(Duration::from_millis(40).saturating_sub(at.elapsed()));
                    }
                }
            }
            out.parked.insert(level, frames);
        }
        for _ in 0..dwell {
            step(&mut world, &mut frame);
        }
        assert!(!world.travel_pending(0), "the travel to level {level:#x} finished");
        assert_eq!(world.client_act(0), dest, "the actor reached act {dest} (level {level:#x})");
        out.arrivals.push(snapshot(&world, level));
    }
    out
}

fn shrines(arrival: &Arrival) -> Vec<(u32, [i32; 2], u8)> {
    arrival.objects.iter().filter(|o| o.3 != 0 && o.4 != 0).map(|o| (o.0, o.2, o.3)).collect()
}

fn compare(fails: &mut Vec<String>, label: &str, want: &Run, got: &Run) {
    for (want, got) in want.arrivals.iter().zip(&got.arrivals) {
        if want.objects != got.objects {
            fails.push(format!(
                "{label} level {:#x}: objects differ: shrines {:?} vs reference {:?}; guids {:?} vs {:?}",
                want.level,
                shrines(got),
                shrines(want),
                got.guids,
                want.guids
            ));
        } else if want.streams != got.streams || want.guids != got.guids {
            fails.push(format!(
                "{label} level {:#x}: streams {:x?} guids {:?} vs reference {:x?} {:?}",
                want.level, got.streams, got.guids, want.streams, want.guids
            ));
        }
    }
}

/// Compare seeds 1, 9 and 13 under every build timing. At matching travel frames, check shrine
/// types, object order, GUIDs, counters and the shared stream.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shrine_types_do_not_depend_on_act_build_timing() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = std::path::Path::new(&data);
    let seeds: Vec<u32> = match std::env::var("D2_SERVER_TEST_SHRINEVAR_SEEDS") {
        Ok(list) => list.split(',').map(|s| s.trim().parse().expect("a u32 seed")).collect(),
        Err(_) => vec![1, 9, 13],
    };
    let none = BTreeMap::new();
    let mut fails = Vec::new();
    for seed in seeds {
        let reference = run(data, seed, Timing::InLoop, &none);
        for arrival in &reference.arrivals {
            eprintln!(
                "shrinevar seed {seed} reference {:#x}: {} objects, shrines (guid, at, id) {:?}, guids {:?}, streams {:x?}",
                arrival.level,
                arrival.objects.len(),
                shrines(arrival),
                arrival.guids,
                arrival.streams
            );
        }
        for timing in [Timing::Waited, Timing::Prebuilt, Timing::Held(37), Timing::Serving] {
            let other = run(data, seed, timing, &none);
            eprintln!("shrinevar seed {seed} {timing:?}: parked frames {:?}", other.parked);
            if other.parked.values().all(|&frames| frames == 0) {
                compare(&mut fails, &format!("seed {seed} {timing:?}"), &reference, &other);
            } else {
                let delayed = run(data, seed, Timing::InLoop, &other.parked);
                compare(&mut fails, &format!("seed {seed} {timing:?} vs in-loop delayed {:?}", other.parked), &delayed, &other);
            }
        }
        if seed == 1 {
            // An extra frame in Upper Kurast can change which draws reach Travincal. Each trap
            // firing consumes the shared object stream and rearms after 15 to 49 frames. Report
            // differences without asserting them.
            let later = run(data, seed, Timing::InLoop, &BTreeMap::from([(TRAVINCAL, 1)]));
            let (want, got) = (&reference.arrivals[10], &later.arrivals[10]);
            assert_eq!(want.level, TRAVINCAL);
            eprintln!(
                "shrinevar seed 1: Travincal one frame later: shrines {:?} guids {:?} (on time {:?} {:?}); stream {:x?} vs {:x?}",
                shrines(got),
                got.guids,
                shrines(want),
                want.guids,
                got.streams.last(),
                want.streams.last()
            );
        }
    }
    assert!(fails.is_empty(), "{} differences:\n{}", fails.len(), fails.join("\n"));
}

/// Each act consumes the shared object stream from the state left by the previous draw.
#[test]
fn acts_draw_one_object_control_stream() {
    use crate::seed::Seed;

    use crate::preset_resources::act1_town::moor_border::room_population::ControlStream;

    let mut model = Seed::from_initial(0x1234_5678);
    let mut act1 = ControlStream::new(Seed::from_initial(0x1234_5678));
    let mut act2 = act1.share();
    assert_eq!(act1.draw(), model.draw());
    assert_eq!(act2.draw(), model.draw(), "Act II continues after Act I's draw");
    assert_eq!(act1.draw_below(7), model.draw_below(7), "Act I continues after Act II's draw");
    assert_eq!(act1.words(), model.words());
    assert_eq!(act2.words(), model.words());
    // A guard taken for a `&mut Seed` call moves the shared stream too.
    act2.seed().draw();
    model.draw();
    assert_eq!(act1.words(), model.words());
}
