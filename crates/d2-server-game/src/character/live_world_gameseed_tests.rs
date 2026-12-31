//! All acts consume one game stream. A forced seed starts at `(s, 666)` and four creation draws
//! seed monster regions, objects, NPCs and quests.
//!
//! Monster placement uses the room seed, then creation takes one game draw. Each gold pile takes
//! two game draws for the item and its modifiers. Predict every result by advancing the same stream
//! in action order.

use std::collections::BTreeMap;

use crate::{
    egress::{
        frame::{Client, STATE_IN_GAME},
        vitals::PlayerVitals,
    },
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    seed::{
        Seed,
        streams::{GameStream, UnitType},
    },
};

use super::{
    super::{LivePlayer, LiveWorld},
    TravelStep,
};
use crate::{quest::act_of_level, world::object_ops::WaypointTravel};

const KIND_D_LEVELS: [i32; 11] = [1, 40, 75, 103, 109, 46, 74, 133, 134, 135, 136];
const LUT_GHOLEIN: i32 = 40;
const DRY_HILLS: i32 = 0x2a;
const COLD_PLAINS: i32 = 3;

pub(super) fn player(guid: u32, name: &str) -> (Client, LivePlayer) {
    let client = Client {
        guid,
        level: 30,
        char_name: name.as_bytes().to_vec(),
        unit: Some(PlayerVitals { hitpoints: 4000 << 8, max_life: 4000 << 8, ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let mut waypoints = crate::world::object_ops::new_waypoints();
    for word in &mut waypoints[1..] {
        *word = 0xffff;
    }
    let mut quest_record = [0; 48];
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
        gold: 50_000,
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

fn take_waypoint(world: &mut LiveWorld, client: usize, level: i32) {
    let travel = WaypointTravel { level, spawn_kind: if KIND_D_LEVELS.contains(&level) { 0xd } else { 0 } };
    let act = world.client_act(client);
    let dest = act_of_level(level);
    if dest != act && !world.act_ready(dest) {
        world.park_travel(client, dest, TravelStep::Waypoint(travel));
        world.wait_for_act_builds();
        return;
    }
    world.finish_waypoint(client, travel).expect("0x49 travel");
}

/// Every holder of the game stream in `world`: the game's `GameRng`, the loot's `GameRng`, the
/// area's combat state and each resident act's population, with their current states.
fn holders(world: &LiveWorld) -> Vec<(String, Seed)> {
    let mut out = vec![
        ("game rng".to_string(), world.rng.game()),
        ("loot rng".to_string(), world.area.st.loot.as_ref().expect("loot").rng.game()),
        ("combat".to_string(), world.area.st.combat.game_seed.read()),
    ];
    for slot in world.acts.iter().flatten() {
        out.push((format!("act {} population", slot.act), slot.world.population.game_seed.read()));
    }
    out
}

/// All holders draw one stream and stand at `model`.
fn assert_one_stream(world: &LiveWorld, model: &Seed, when: &str) {
    let base = world.rng.share_game();
    assert!(world.area.st.loot.as_ref().expect("loot").rng.share_game().same_stream(&base), "{when}: loot rng is the game stream");
    assert!(world.area.st.combat.game_seed.same_stream(&base), "{when}: combat is the game stream");
    for slot in world.acts.iter().flatten() {
        assert!(slot.world.population.game_seed.same_stream(&base), "{when}: act {} population is the game stream", slot.act);
        assert_eq!(slot.world.population.init_seed_low(), world.rng.map_seed(), "{when}: act {} pInitSeed.nSeedLow is the map word", slot.act);
    }
    for (holder, state) in holders(world) {
        assert_eq!(state.words(), model.words(), "{when}: {holder}");
    }
}

/// Drop 100 gold as one pile and return its initial and modifier seeds.
fn drop_gold(world: &mut LiveWorld, peer: Peer, client: usize) -> (u32, u32) {
    let guid = world.game.clients[client].guid;
    let before = world.shared_guids.last(UnitType::Item);
    let mut packet = vec![0x50];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet.extend_from_slice(&100u32.to_le_bytes());
    world.apply(peer, &packet);
    let item = world.shared_guids.last(UnitType::Item);
    assert_eq!(item, before + 1, "one gold pile");
    let loot = world.area.st.loot.as_ref().expect("loot");
    let pile = &loot.items[loot.find(item).expect("the pile is on the ground")].item;
    (pile.init_seed, pile.mod_seed)
}

/// Alternate gold drops, monster creation and room population across Acts I and II. Check each draw
/// and every holder's state against one shared sequence.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn acts_draw_one_game_stream() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = std::path::Path::new(&data);
    let seed = 1;
    let (a_client, actor) = player(1, "GameSeedActor");
    let (w_client, watcher) = player(2, "GameSeedWatch");
    let peer_a = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let peer_w = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &actor, seed).unwrap();
    world.act_builds.in_loop = true;

    // Start with the forced seed and the four creation draws.
    let mut model = Seed::from_initial(seed);
    for _ in 0..4 {
        model.draw();
    }
    assert_eq!(world.rng.map_seed(), seed);
    eprintln!("gameseed: after GameCreateBattleNetGame: {:x?} (model {:x?})", world.rng.game().words(), model.words());
    assert_one_stream(&world, &model, "game created");

    world.admit(peer_a, a_client, &actor, &[], None, &|_, _, _| Ok(())).unwrap();
    world.admit(peer_w, w_client, &watcher, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.game.clients[1].connection_state = STATE_IN_GAME;
    let mut frame = 1u32;
    let step = |world: &mut LiveWorld, frame: &mut u32| {
        world.frame(*frame, BTreeMap::new()).unwrap();
        world.flush(peer_a, false);
        world.flush(peer_w, false);
        *frame += 1;
    };
    for _ in 0..30 {
        step(&mut world, &mut frame);
    }
    // The actor goes to Lut Gholein (Act II); the watcher stays in the Rogue Encampment.
    take_waypoint(&mut world, 0, LUT_GHOLEIN);
    for _ in 0..30 {
        step(&mut world, &mut frame);
    }
    assert_eq!((world.client_act(0), world.client_act(1)), (1, 0));
    // Wherever the stream stands now, both acts draw on from this one state.
    let mut model = world.rng.game();
    assert_one_stream(&world, &model, "both acts resident");
    // Idle town frames draw nothing from the game stream.
    for _ in 0..25 {
        step(&mut world, &mut frame);
    }
    assert_one_stream(&world, &model, "idle towns");

    let mut log = Vec::new();
    for round in 0..3 {
        for (act, peer, client) in [(1u8, peer_a, 0usize), (0, peer_w, 1)] {
            let got = drop_gold(&mut world, peer, client);
            let want = (model.draw(), model.draw());
            log.push(format!("round {round} act {act} gold {got:08x?} want {want:08x?}"));
            assert_eq!(got, want, "round {round}: gold dropped in act {act}");
            assert_one_stream(&world, &model, &format!("round {round} gold in act {act}"));
            step(&mut world, &mut frame);
            assert_one_stream(&world, &model, &format!("round {round} frame after gold in act {act}"));
        }
        // Create a monster outside room population, as when loading a hireling.
        let (_, got) = world.create_monster_unit();
        let want = Seed::from_initial(model.draw()).words();
        log.push(format!("round {round} monster {got:08x?} want {want:08x?}"));
        assert_eq!(got, want, "round {round}: monster unit seed");
        assert_one_stream(&world, &model, &format!("round {round} monster"));
    }

    // Populations: the actor's Dry Hills (Act II) arrival draws the stream (density rolls and
    // unit seeds); the watcher's gold in Act I then continues from where Act II left it, and the
    // watcher's Cold Plains (Act I) population after it moves Act II's view too.
    let before = world.rng.game();
    take_waypoint(&mut world, 0, DRY_HILLS);
    for _ in 0..12 {
        step(&mut world, &mut frame);
    }
    let after_act2 = world.rng.game();
    assert_ne!(before, after_act2, "the Dry Hills population drew the game stream");
    let mut model = after_act2.clone();
    assert_one_stream(&world, &model, "after the Act II population");
    let got = drop_gold(&mut world, peer_w, 1);
    let want = (model.draw(), model.draw());
    log.push(format!("act 0 gold after Act II population {got:08x?} want {want:08x?}"));
    assert_eq!(got, want, "Act I gold continues after the Act II population");
    take_waypoint(&mut world, 1, COLD_PLAINS);
    for _ in 0..12 {
        step(&mut world, &mut frame);
    }
    let after_act1 = world.rng.game();
    assert_ne!(after_act1, model, "the Cold Plains population drew the game stream");
    let mut model = after_act1;
    assert_one_stream(&world, &model, "after the Act I population");
    let got = drop_gold(&mut world, peer_a, 0);
    let want = (model.draw(), model.draw());
    log.push(format!("act 1 gold after Act I population {got:08x?} want {want:08x?}"));
    assert_eq!(got, want, "Act II gold continues after the Act I population");
    for line in log {
        eprintln!("gameseed: {line}");
    }
}

/// `GameStream::share` hands out one stream; `clone` (and `GameRng::clone`) a snapshot.
#[test]
fn game_stream_share_and_snapshot() {
    let mut model = Seed::from_initial(0x1234_5678);
    let mut act1 = GameStream::new(Seed::from_initial(0x1234_5678));
    let mut act2 = act1.share();
    let mut copy = act1.clone();
    assert!(act1.same_stream(&act2));
    assert!(!act1.same_stream(&copy));
    assert_eq!(act1.draw(), model.draw());
    assert_eq!(act2.fork(), Seed::from_initial(model.draw()), "Act II continues after Act I's draw");
    assert_eq!(act1.draw_below(7), model.draw_below(7), "Act I continues after Act II's draw");
    assert_eq!(act2.words(), model.words());
    // The snapshot still stands at the start.
    assert_eq!(copy.draw(), Seed::from_initial(0x1234_5678).draw());

    let mut rng = crate::seed::streams::GameRng::create(7, &mut NoClock);
    let mut population = rng.share_game();
    let mut loot = rng.clone();
    loot.adopt_game(rng.share_game());
    let mut model = rng.game();
    let monster = rng.create_unit(UnitType::Monster).seed.expect("seed");
    assert_eq!(monster, Seed::from_initial(model.draw()));
    assert_eq!(population.draw(), model.draw());
    let item = loot.create_unit(UnitType::Item);
    assert_eq!(item.seed, Some(Seed::from_initial(model.draw())));
    assert_eq!(item.item_seed, Some(Seed::from_initial(model.draw())));
    assert_eq!(rng.game(), model);
    let detached = rng.clone();
    population.draw();
    assert_ne!(detached.game(), rng.game(), "a clone owns a snapshot");
}

struct NoClock;

impl crate::seed::streams::CreationClock for NoClock {
    fn performance_counter_low(&mut self) -> u32 {
        0
    }
    fn time32(&mut self) -> u32 {
        0
    }
    fn tick_count(&mut self) -> u32 {
        0
    }
}
