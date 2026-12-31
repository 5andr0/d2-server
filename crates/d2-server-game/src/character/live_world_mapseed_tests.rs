//! All acts use the map seed sent in 0x03. Forced seeds supply the map word directly. Clock seeding
//! mixes the first game draw again. Before the first room population a join consumes one player
//! link draw and two draws per restored item.

use std::{cell::RefCell, collections::BTreeMap, path::Path};

use crate::{
    data_source::DataSource,
    egress::{frame::Client, vitals::PlayerVitals},
    multi_peer::{ConnectionId, Peer, PeerIdentity},
};

use d2_gs::d2gs_messages::ServerMessage;

use super::super::{LivePlayer, LiveWorld};
use crate::world::generated::{WorldRoom, WorldSource};

fn player() -> (Client, LivePlayer) {
    let client = Client {
        guid: 1,
        level: 30,
        char_name: b"MapSeed".to_vec(),
        unit: Some(PlayerVitals { hitpoints: 4000 << 8, max_life: 4000 << 8, ..PlayerVitals::default() }),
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
    (client, player)
}

/// `(level, origin, size, flags)` of each room: the comparable part of an act's room set.
fn layout(rooms: &[WorldRoom]) -> Vec<(i32, [i32; 2], [i32; 2], u32)> {
    rooms.iter().map(|room| (room.level, room.origin, room.size, room.flags)).collect()
}

/// Generate an act layout independently of the live game.
fn expected_layout(data: &Path, act: u8, map_seed: u32) -> Vec<(i32, [i32; 2], [i32; 2], u32)> {
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let (source, stage) = match act {
        0 => WorldSource::generate(&mut archives, map_seed),
        1 => WorldSource::generate_act2(&mut archives, map_seed),
        _ => unreachable!("acts I and II only"),
    }
    .unwrap();
    let mut rooms: Vec<(i32, [i32; 2], [i32; 2], u32)> =
        source.town.plan.rooms.iter().map(|room| (source.town_level, room.origin, room.size, room.flags)).collect();
    rooms.extend(stage.rooms.iter().map(|room| (room.level, room.origin, room.size, room.flags)));
    rooms
}

/// Compare Acts I and II against independent layouts built from the seed in 0x03. Cover forced and
/// clock seeds and verify that changing the seed can change the layout.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn acts_are_built_from_the_game_map_word() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let (client, actor) = player();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut fails = Vec::new();
    let mut act1_layouts = Vec::new();
    for forced in [1u32, 3, 0x1234_5678, crate::seed::streams::FORCED_SEED_SENTINEL] {
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &actor, forced).unwrap();
        let map_seed = world.rng.map_seed();
        if forced != crate::seed::streams::FORCED_SEED_SENTINEL && map_seed != forced {
            fails.push(format!("forced seed {forced:#x}: map word {map_seed:#x}"));
        }
        let act1 = layout(&world.act_slot(0).world.rooms);
        if act1 != expected_layout(data, 0, map_seed) {
            fails.push(format!("forced seed {forced:#x}: Act I rooms are not AllocAct's rooms of map word {map_seed:#x}"));
        }
        act1_layouts.push((map_seed, act1));
        // The join's 0x03 names the same word.
        let sent = RefCell::new(Vec::new());
        world
            .admit(peer, client.clone(), &actor, &[], None, &|_, messages, _| {
                sent.borrow_mut().extend(messages.iter().cloned());
                Ok(())
            })
            .unwrap();
        let load = sent.borrow().iter().find_map(|message| match message {
            ServerMessage::LoadAct(load) => Some(load.game_seed),
            _ => None,
        });
        if load != Some(map_seed) {
            fails.push(format!("forced seed {forced:#x}: the join 0x03 sends {load:x?}, the rooms use {map_seed:#x}"));
        }
        world.frame(1, BTreeMap::new()).unwrap();
        world.ensure_act(1).unwrap();
        let act2 = layout(&world.act_slot(1).world.rooms);
        if act2 != expected_layout(data, 1, map_seed) {
            fails.push(format!("forced seed {forced:#x}: Act II rooms are not AllocAct's rooms of map word {map_seed:#x}"));
        }
        eprintln!("forced {forced:#x}: map word {map_seed:#x}, Act I {} rooms, Act II {} rooms", act1_layouts.last().unwrap().1.len(), act2.len());
    }
    let (first, second) = (&act1_layouts[0], &act1_layouts[2]);
    if first.1 == second.1 {
        fails.push(format!("map words {:#x} and {:#x} gave one Act I layout", first.0, second.0));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Exercise forced and clock-like seeds. Seeds 15, 17, 21, 34 and 37 include a City of the Damned
/// preset with conditional units.
const PROBE_MAP_WORDS: [u32; 20] = [
    1, 2, 3, 4, 5, 9, 13, 15, 17, 21, 34, 37, 66, 100, 1000, 0x1234_5678, 0x26af_b209, 0xdead_beef, 0x7fff_ffff,
    0xffff_0000,
];

/// Known missing levels as (map seed, act, level).
const KNOWN_UNGENERATED: [(u32, u8, i32); 0] = [];

/// Check every expected level for each seed. Missing levels are unreachable in that game.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn every_act_generates_every_level_for_the_probe_map_words() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let words: Vec<u32> = match std::env::var("D2_SERVER_TEST_MAP_WORDS") {
        Ok(list) => list.split(',').map(|w| parse_word(w.trim())).collect(),
        Err(_) => PROBE_MAP_WORDS.to_vec(),
    };
    let results: Vec<(u32, Vec<(u8, String)>)> = std::thread::scope(|scope| {
        let chunks: Vec<Vec<u32>> = words.chunks(words.len().div_ceil(4)).map(<[u32]>::to_vec).collect();
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                scope.spawn(move || {
                    let mut archives = DataSource::open_legacy(data, true).unwrap();
                    chunk
                        .into_iter()
                        .map(|word| {
                            let mut skipped = Vec::new();
                            for act in 0..5u8 {
                                let generated = match act {
                                    0 => WorldSource::generate(&mut archives, word),
                                    1 => WorldSource::generate_act2(&mut archives, word),
                                    2 => WorldSource::generate_act3(&mut archives, word),
                                    3 => WorldSource::generate_act4(&mut archives, word),
                                    _ => WorldSource::generate_act5(&mut archives, word),
                                };
                                match generated {
                                    Ok((source, _)) => {
                                        if let Some(error) = &source.plains_error {
                                            skipped.extend(error.lines().map(|line| (act, line.to_string())));
                                        }
                                    }
                                    Err(error) => skipped.push((act, format!("not generated: {error}"))),
                                }
                            }
                            (word, skipped)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|handle| handle.join().unwrap()).collect()
    });
    let mut fails = Vec::new();
    let mut known_seen = Vec::new();
    for (word, skipped) in &results {
        eprintln!("map word {word:#x}: {} skipped", skipped.len());
        for (act, line) in skipped {
            eprintln!("  act {act}: {line}");
            let known = KNOWN_UNGENERATED
                .iter()
                .find(|&&(w, a, level)| w == *word && a == *act && line.starts_with(&format!("level {level}:")));
            match known {
                Some(&entry) => known_seen.push(entry),
                None => fails.push(format!("{word:#x} act {act}: {line}")),
            }
        }
    }
    for entry in KNOWN_UNGENERATED {
        if words.contains(&entry.0) && !known_seen.contains(&entry) {
            fails.push(format!("{entry:x?} is generated now: drop it from KNOWN_UNGENERATED"));
        }
    }
    assert!(fails.is_empty(), "{} skipped levels:
{}", fails.len(), fails.join("
"));
}

fn parse_word(text: &str) -> u32 {
    match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).expect("a hex map word"),
        None => text.parse().expect("a map word"),
    }
}

/// The game-stream draws from `from` to `to` (`None` past 64).
fn draws_between(from: &crate::seed::Seed, to: &crate::seed::Seed) -> Option<usize> {
    let mut at = from.clone();
    (0..=64).find(|_| {
        let found = at.words() == to.words();
        at.draw();
        found
    })
}

/// A save carrying three equipped items (javelin, buckler, ring), restored as a join would.
fn three_item_player(data: &Path, world: &LiveWorld, mut player: LivePlayer) -> LivePlayer {
    use std::sync::Arc;

    use crate::item::{equip::body, ground::Loot};

    let loot_data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let mut probe = Loot::new(loot_data, 1);
    for (code, loc) in [(*b"jav ", body::RIGHT_ARM), (*b"buc ", body::LEFT_ARM), (*b"rin ", body::RIGHT_RING)] {
        let guid = probe.place(&mut crate::path::CollisionMap::default(), code, (100, 100), 1, true, None).unwrap();
        let index = probe.find(guid).unwrap();
        let mut item = probe.take_from_ground(&mut crate::path::CollisionMap::default(), index);
        item.place_on_body(loc);
        probe.inventory(0).items.push(item);
    }
    let list = probe.carried_item_list(0);
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let save = character.write_with_carried(&character.empty_save("MapSeed", 0, true).unwrap(), true, &list, 0, 0).unwrap();
    let (range, records) = character.player_items(&save).unwrap();
    player.items = Some((records, save[range].to_vec()));
    player
}

/// Before room population, joining takes one draw for the player link and two per restored item.
/// Expect one draw without items and seven with three items.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_join_draws_the_player_link_and_two_seeds_per_item() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut got = Vec::new();
    for with_items in [false, true] {
        let (client, actor) = player();
        let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &actor, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
        let actor = if with_items { three_item_player(data, &world, actor) } else { actor };
        let before = world.rng.game();
        world.admit(peer, client, &actor, &[], None, &|_, _, _| Ok(())).unwrap();
        let count = world.area.st.loot.as_mut().unwrap().inventory(0).items.len();
        assert_eq!(count, if with_items { 3 } else { 0 });
        got.push(draws_between(&before, &world.rng.game()));
    }
    assert_eq!(got, vec![Some(1), Some(7)]);
}

/// For seed 3, each same-act warp must have exactly one neighboring room in the destination level
/// and a matching visibility link back.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn warp_rooms_hold_the_destination_warp_room_as_a_near_room() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let data = Path::new(&data);
    let (_, actor) = player();
    let map_seed = crate::world::generated::COMMITTED_MAP_SEED;
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(data), &actor, map_seed).unwrap();
    let mut fails = Vec::new();
    let mut linked = 0;
    for act in 0..5u8 {
        world.ensure_act(act).unwrap();
        let (source, _) = super::act_source(&crate::data_source::DataRoot::legacy(data), true, 0, act, map_seed).unwrap();
        let slot_world = &world.act_slot(act).world;
        let rooms = &slot_world.rooms;
        let levels: std::collections::BTreeSet<i32> = rooms.iter().map(|room| room.level).collect();
        let town = crate::world::generated::WildLevelSource { id: source.town_level, vis: source.town.plan.vis, warp: source.town.plan.warp };
        let all: Vec<_> = source.wild_levels.iter().copied().chain(std::iter::once(town)).collect();
        for (index, room) in rooms.iter().enumerate() {
            let Some(wild) = all.iter().find(|level| level.id == room.level) else { continue };
            for slot in 0..8 {
                let (destination, warp) = (wild.vis[slot], wild.warp[slot]);
                if room.flags & (0x10 << slot) == 0 || warp == -1 || !levels.contains(&destination) || room.level == 0x85 {
                    continue;
                }
                let near: Vec<usize> =
                    slot_world.near(index).iter().copied().filter(|&near| rooms[near].level == destination).collect();
                let back_vis = all.iter().find(|level| level.id == destination).map(|level| level.vis);
                let flagged_back = |near: usize| {
                    back_vis.is_some_and(|vis| (0..8).any(|s| vis[s] == room.level && rooms[near].flags & (0x10 << s) != 0))
                };
                if near.len() != 1 || !flagged_back(near[0]) {
                    fails.push(format!(
                        "act {act} level {} room {index} slot {slot} -> level {destination} (warp {warp}): near rooms of the destination {near:?}",
                        room.level
                    ));
                } else {
                    linked += 1;
                }
            }
        }
    }
    eprintln!("{linked} warp Vis links");
    assert!(linked > 0, "no warp Vis slot in any act");
    assert!(fails.is_empty(), "{fails:#?}");
}
