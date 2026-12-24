//! The live-world realm test walks a fixed route (`tests/support/live_world_route.rs`); this
//! test re-plans it on the committed layout so a layout change shows up here, with the new
//! constants, instead of as a stuck walker over TCP.

use std::collections::{HashMap, VecDeque};

use crate::data_source::DataSource;

use crate::{
    path::{CollisionMap, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    live_handoff::LiveGame,
    preset_resources::act1_town::moor_border::room_population::PopulationStart,
    seed::Seed,
    world::generated::{MOOR_LEVEL, TOWN_LEVEL, World, WorldSource},
};

include!("../../../../tests/support/live_world_route.rs");

/// Cells past the Blood Moor border the route ends at.
const MOOR_DEPTH: u32 = 150;

/// Every room of one generation realized; the layout does not depend on the population seeds.
/// Also returns the subtile box (x0, y0, x1, y1, half open) of the encampment's rooms.
fn realized() -> (CollisionMap, Vec<i32>, [i32; 2], [i32; 4]) {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let mut archives = DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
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
    for room in 0..world.rooms.len() {
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        previous = Some(room);
    }
    let levels = world.rooms.iter().map(|room| room.level).collect();
    let mut town = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for room in world.rooms.iter().filter(|room| room.level == TOWN_LEVEL) {
        town[0] = town[0].min(room.origin[0] * 5);
        town[1] = town[1].min(room.origin[1] * 5);
        town[2] = town[2].max((room.origin[0] + room.size[0]) * 5);
        town[3] = town[3].max((room.origin[1] + room.size[1]) * 5);
    }
    (map, levels, source.start.subtile, town)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_route_follows_open_cells_into_the_blood_moor() {
    let (map, levels, start, town_box) = realized();
    let open = |x: i32, y: i32| {
        (-1..=1).all(|dy| {
            (-1..=1).all(|dx| {
                let room = map.room_at(x + dx, y + dy);
                room.is_some() && !map.block_player_type(room, x + dx, y + dy, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
            })
        })
    };
    let level = |[x, y]: [i32; 2]| map.room_at(x, y).map(|room| levels[room]);
    let mut tree: HashMap<[i32; 2], ([i32; 2], u32)> = HashMap::from([(start, (start, 0))]);
    let mut queue = VecDeque::from([start]);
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
    let border = tree.iter().filter(|(at, _)| level(**at) == Some(MOOR_LEVEL)).map(|(_, &(_, depth))| depth).min().unwrap();
    let goal = *tree
        .iter()
        .filter(|(at, _)| level(**at) == Some(MOOR_LEVEL))
        .min_by_key(|&(at, &(_, depth))| ((i64::from(depth) - i64::from(border + MOOR_DEPTH)).abs(), *at))
        .unwrap()
        .0;
    let mut path = vec![goal];
    while let Some(&(parent, depth)) = tree.get(path.last().unwrap()) {
        if depth == 0 {
            break;
        }
        path.push(parent);
    }
    path.reverse();
    let mut points: Vec<[i32; 2]> = path.iter().copied().skip(8).step_by(8).collect();
    if points.last() != path.last() {
        points.push(goal);
    }
    let moor_from = points.iter().position(|&at| level(at) == Some(MOOR_LEVEL)).unwrap();
    let route: Vec<[u16; 2]> = points.iter().map(|at| at.map(|v| v as u16)).collect();
    let town = start.map(|v| v as u16);
    let rows: Vec<String> = route.iter().map(|[x, y]| format!("[{x}, {y}]")).collect();
    let expected = format!(
        "LIVE_TOWN_START = {town:?}; LIVE_TOWN_BOX = {town_box:?}; LIVE_ROUTE_MOOR_FROM = {moor_from}; LIVE_ROUTE = &[{}];",
        rows.join(", ")
    );
    assert_eq!(LIVE_TOWN_START, town, "{expected}");
    assert_eq!(LIVE_TOWN_BOX, town_box, "{expected}");
    assert_eq!(LIVE_ROUTE, route.as_slice(), "{expected}");
    assert_eq!(LIVE_ROUTE_MOOR_FROM, moor_from, "{expected}");
}

/// Join with saved points and NPC introductions, apply quest requests, then check saved state and
/// departure callbacks.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_hosts_the_quest_join_requests_save_and_leave() {
    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld, STAT_NEWSKILLS, STAT_STATPTS};
    use crate::quest::{Request, code, spoken_bit};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let guid = 1;
    let client = Client {
        guid,
        unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let spoken = 1 << spoken_bit(0x94);
    let intro2 = 1 << spoken_bit(0x9b);
    let player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 30,
        dexterity: 20,
        vitality: 25,
        energy: 10,
        armor_class: 5,
        stat_points: 3,
        new_skills: 1,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken,
        intro2,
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
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    let quests = world.area.quests().unwrap();
    assert_eq!((quests.players[0].spoken, quests.players[0].intro2), (spoken, intro2));
    assert_eq!(quests.players[0].level, Some(1));

    let unit_stat = |world: &LiveWorld, stat: u32| {
        world.area.st.units.iter().find(|unit| unit.client == Some(0)).unwrap().base_stats().get(&stat).copied()
    };
    assert_eq!((unit_stat(&world, STAT_STATPTS), unit_stat(&world, STAT_NEWSKILLS)), (Some(3), Some(1)));
    let ground = world.area.st.loot.as_ref().unwrap().items.len();
    world.game.clients[0].changed_stats.clear();
    world
        .apply_quest_requests(vec![
            Request::NewSkills { client: 0 },
            Request::AddStat { client: 0, stat: STAT_STATPTS as u16, value: 5 },
            Request::Sound { client: 0, sound: 0x4B, only_self: true },
            Request::SaveFile,
            Request::RewardItem { client: 0, code: code(b"hp1 "), level: 1, quality: 2, must_drop: true },
            Request::InitLevel { client: 0, level: 1 },
        ])
        .unwrap();
    assert_eq!((unit_stat(&world, STAT_STATPTS), unit_stat(&world, STAT_NEWSKILLS)), (Some(8), Some(2)));
    assert_eq!(world.game.clients[0].changed_stats, vec![(STAT_NEWSKILLS as u16, 2), (STAT_STATPTS as u16, 8)]);
    // Realm games ignore client save requests.
    assert!(world.take_death_saves().is_empty());
    // The identified reward enters the inventory grid.
    let loot = world.area.st.loot.as_ref().unwrap();
    assert_eq!(loot.items.len(), ground);
    let reward = loot.inventories.iter().find(|inv| inv.client == 0).unwrap().items.iter().find(|item| item.code == code(b"hp1 ")).unwrap();
    assert_eq!((reward.mode, reward.page), (crate::item::generate::mode::CONTAINER, crate::item::pickup::PAGE_INVENTORY));
    assert_ne!(reward.flags & crate::item::generate::flag::IDENTIFIED, 0);
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let sent: Vec<u8> = world.flush(peer, false).concat();
    let sound = crate::world::portal::player_sound(guid, 0x4B);
    assert!(!sent.windows(sound.len()).any(|window| window == sound.as_slice()));
    assert_eq!(world.game.clients[0].event_sound, Some((sound, Some(0))));
    // Returning to the encampment sends 0x15 with the reassign flag.
    assert!(sent.windows(2).any(|window| window == [0x15, 0]), "{sent:02x?}");

    let save = world.save_state(peer);
    // The header stores the game's map seed.
    assert_eq!(save.init_seed, Some(world.rng.map_seed()));
    assert!(save.stats.contains(&(STAT_STATPTS, 8)) && save.stats.contains(&(STAT_NEWSKILLS, 2)), "{:?}", save.stats);
    assert_eq!(save.intro, Some(super::super::save_file::NpcIntroBanks { difficulty: 0, spoken, intro2 }));
    assert_eq!(save.quests, Some((0, [0; 48])));

    world.remove(peer);
    assert!(world.area.quests().unwrap().players[0].left);
    let departed = world.save_state(peer);
    assert_eq!((departed.quests, departed.intro), (save.quests, save.intro));
}

/// Crossing the encampment border updates the quest player's room and level before quest handlers
/// process entry into the Blood Moor.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_moves_the_quest_player_into_the_blood_moor() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let client = Client {
        guid: 1,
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
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    assert_eq!(world.area.quests().unwrap().players[0].level, Some(1));

    let mut frame = 1;
    let mut levels = Vec::new();
    for target in &LIVE_ROUTE[..LIVE_ROUTE_MOOR_FROM + 2] {
        let mut run = vec![0x03];
        run.extend_from_slice(&target[0].to_le_bytes());
        run.extend_from_slice(&target[1].to_le_bytes());
        world.apply(peer, &run);
        for _ in 0..250 {
            world.frame(frame, BTreeMap::new()).unwrap();
            world.flush(peer, false);
            frame += 1;
            let level = world.area.quests().unwrap().players[0].level;
            if levels.last() != Some(&level) {
                levels.push(level);
            }
            let at = world.slots[0].as_ref().unwrap().walker.path.subtile();
            if at[0].abs_diff(target[0]) <= 2 && at[1].abs_diff(target[1]) <= 2 {
                break;
            }
        }
    }
    assert_eq!(levels, [Some(1), Some(MOOR_LEVEL)], "the quest level follows the unit across the border");
    let quests = world.area.quests().unwrap();
    let room = quests.players[0].room.expect("the quest room follows the unit");
    assert_eq!(world.act_slot(0).world.rooms[room as usize].level, MOOR_LEVEL);
}

/// Telekinesis uses the object's fixed position and queues activation without a distance limit.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_operates_an_object_for_telekinesis() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};
    use crate::world::object_ops::operate;

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let client = Client {
        guid: 1,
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
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let closed = |world: &LiveWorld| {
        world
            .act_slot(0)
            .world
            .objects
            .iter()
            .find(|object| {
                object.mode == 0
                    && object.targetable
                    && matches!(object.shape.operate, operate::OPEN_CHEST_SPAWN_MONSTER | operate::OPEN_CHEST_NO_MONSTER | operate::OPEN_CONTAINER)
            })
            .map(|object| (object.guid, object.position))
    };

    let mut frame = 1;
    let mut chest = None;
    'route: for target in &LIVE_ROUTE[..] {
        let mut run = vec![0x03];
        run.extend_from_slice(&target[0].to_le_bytes());
        run.extend_from_slice(&target[1].to_le_bytes());
        world.apply(peer, &run);
        for _ in 0..250 {
            world.frame(frame, BTreeMap::new()).unwrap();
            world.flush(peer, false);
            frame += 1;
            chest = closed(&world);
            if chest.is_some() {
                break 'route;
            }
            let at = world.slots[0].as_ref().unwrap().walker.path.subtile();
            if at[0].abs_diff(target[0]) <= 2 && at[1].abs_diff(target[1]) <= 2 {
                break;
            }
        }
    }
    let (guid, position) = chest.expect("a closed chest along the route");

    let mut target = vec![0x06];
    target.extend_from_slice(&2_u32.to_le_bytes());
    target.extend_from_slice(&guid.to_le_bytes());
    world.apply(peer, &target);
    assert_eq!(world.area.st.combat.summon.skill_objects.get(&guid).map(|o| o.pos), Some((position[0], position[1])));

    let unit = world.area.st.units.iter().find(|unit| unit.client == Some(0)).unwrap().id;
    world.area.st.combat.summon.object_operates.push((unit, guid));
    world.frame(frame, BTreeMap::new()).unwrap();
    let sent: Vec<u8> = world.flush(peer, false).concat();
    assert!(world.area.st.combat.summon.object_operates.is_empty());
    let opened = world.act_slot(0).world.object(guid).expect("the chest");
    assert_ne!(opened.mode, 0, "the operate opened the chest {guid} at {position:?}; sent {sent:02x?}");
}

/// Activating a well through Telekinesis consumes one charge. Each eligible vital gains `Parm[1] *
/// max >> 8` up to its maximum. Check updates for stats 6, 8 and 10 subject to the life and mana
/// settings in `Parm[3]`.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_heals_the_player_at_a_healing_well() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals, writers::set_attribute},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};
    use crate::world::object_ops::operate;

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let client = Client {
        guid: 1,
        unit: Some(PlayerVitals {
            hitpoints: 4000 << 8,
            max_life: 4000 << 8,
            mana: 100 << 8,
            max_mana: 100 << 8,
            stamina: 80 << 8,
            max_stamina: 80 << 8,
            ..PlayerVitals::default()
        }),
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
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.frame(1, BTreeMap::new()).unwrap();
    world.flush(peer, false);

    // A healing well (the first objects.txt row with OperateFn 22) beside the player.
    let class = (0..1000)
        .find(|&class| world.act_slot(0).world.population.object_shape(class).is_ok_and(|shape| shape.operate == operate::HEALING_WELL))
        .expect("a healing well row");
    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    let at = world.slots[0].as_ref().unwrap().walker.path.subtile();
    let guid = world
        .acts[0]
        .as_mut()
        .unwrap()
        .world
        .create_object(&mut world.area.st.map, class, [i32::from(at[0]) + 4, i32::from(at[1])], room, 0)
        .unwrap();
    let frame = 2;
    let (charges, parm) = world.act_slot(0).world.object(guid).map(|object| (object.shrine, object.shape.parm)).unwrap();

    // Half of each maximum, set where the area reads it in (the client's vitals).
    let vitals = world.game.clients[0].unit.as_mut().unwrap();
    assert!(vitals.max_life > 0 && vitals.max_stamina > 0, "{vitals:?}");
    let max = [vitals.max_life, vitals.max_mana, vitals.max_stamina];
    let low = max.map(|max| max / 2);
    vitals.hitpoints = low[0];
    vitals.mana = low[1];
    vitals.stamina = low[2];
    let raised = |at: usize| ((parm[1] as u32).wrapping_mul(max[at] as u32) >> 8).wrapping_add(low[at] as u32).min(max[at] as u32) as i32;
    let mut expected = Vec::new();
    let mut after = low;
    for (at, stat, allowed) in [(0, 6_u16, parm[3] & 2 != 0), (1, 8, parm[3] & 1 != 0), (2, 10, true)] {
        if allowed && low[at] < max[at] {
            after[at] = raised(at);
            expected.push(set_attribute(stat, after[at] as u32).unwrap());
        }
    }
    assert!(!expected.is_empty(), "the well {guid} changes nothing: parm {parm:?}, max {max:?}");

    let unit = world.area.st.units.iter().find(|unit| unit.client == Some(0)).unwrap().id;
    world.area.st.combat.summon.object_operates.push((unit, guid));
    world.frame(frame, BTreeMap::new()).unwrap();
    let sent: Vec<u8> = world.flush(peer, false).concat();
    let expected: Vec<u8> = expected.concat();
    assert!(sent.windows(expected.len()).any(|window| window == expected), "parm {parm:?}: {expected:02x?} in {sent:02x?}");
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!([vitals.hitpoints, vitals.mana, vitals.stamina], after);
    assert!(charges > 0, "the new well {guid} of class {class} has no charge");
    assert_eq!(world.act_slot(0).world.object(guid).unwrap().shrine, charges - 1);
}

/// A sparkly chest (class 0x18d) rolls modulo 10000 and selects the level's chest drops. Nearby
/// ground items reach the player as 0x9C.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_drops_the_items_of_a_sparkly_chest() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let client = Client {
        guid: 1,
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
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.frame(1, BTreeMap::new()).unwrap();
    world.flush(peer, false);

    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    let at = world.slots[0].as_ref().unwrap().walker.path.subtile();
    let guid = world
        .acts[0]
        .as_mut()
        .unwrap()
        .world
        .create_object(&mut world.area.st.map, 0x18d, [i32::from(at[0]) + 4, i32::from(at[1])], room, 0)
        .unwrap();
    // A locked chest requires a key this player lacks.
    world.act_slot_mut(0).world.object_mut(guid).unwrap().shrine &= 0x7f;
    let before = world.area.st.loot.as_ref().unwrap().items.len();

    let unit = world.area.st.units.iter().find(|unit| unit.client == Some(0)).unwrap().id;
    world.area.st.combat.summon.object_operates.push((unit, guid));
    world.frame(2, BTreeMap::new()).unwrap();
    let mut sent: Vec<u8> = world.flush(peer, false).concat();
    world.frame(3, BTreeMap::new()).unwrap();
    sent.extend(world.flush(peer, false).concat());

    assert!(world.act_slot(0).world.object_requests.iter().all(|request| !matches!(request, crate::world::object_ops::ObjectRequest::SparklyChestDrops { .. })));
    let loot = world.area.st.loot.as_ref().unwrap();
    let dropped: Vec<_> = loot.items[before..].iter().map(|ground| (ground.item.class_id, ground.item.quality, ground.item.pos)).collect();
    assert!(!dropped.is_empty(), "the sparkly chest {guid} dropped nothing; sent {sent:02x?}");
    for ground in &loot.items[before..] {
        let guid = ground.item.guid.to_le_bytes();
        let shown = sent.windows(8).any(|w| w[0] == 0x9c && w[1] == 0 && w[4..8] == guid);
        assert!(shown, "item {:?} not sent as 0x9C: {dropped:?}", ground.item.guid);
    }
}

/// A dead hireling stays unplaced. Its owner receives the name ID and revival cost in 0x9B before
/// quest initialization.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_sends_the_revive_cost_of_a_dead_saved_hireling() {
    use d2_save::save_header::SavedHireling;
    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let client = Client {
        guid: 1,
        unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    // A Rogue Scout (hireling id 1) with enough experience for a level above 1.
    let hireling = SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 100_000, dead: true };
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
        hireling: Some(hireling),
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let sent: Vec<u8> = world.flush(peer, false).concat();
    // The owner receives no 0x81 during loading. Removing the dead hireling also leaves the pet
    // list after 0x5B empty. The level message still names the hireling.
    assert!(!sent.windows(2).any(|window| window == [0x81, 7]), "{sent:02x?}");
    let level_message = crate::monster::live::combat::merc_load::LEVEL_MESSAGE;
    let (merc_guid, after_text) = world
        .area
        .st
        .units
        .iter()
        .filter(|unit| unit.client.is_none())
        .find_map(|unit| {
            let text = crate::quest::npc_info(1, unit.guid, &[(3, level_message)]);
            sent.windows(text.len()).position(|window| window == text.as_slice()).map(|at| (unit.guid, at + text.len()))
        })
        .expect("MercApplyLevelStats' level text");
    let merc = world.area.st.units.iter().find(|unit| unit.guid == merc_guid && unit.client.is_none()).expect("the hireling unit");
    let level = merc.stat(12);
    assert!(level > 1, "level {level}");
    // The revival offer follows the level message and precedes quest initialization.
    assert_eq!(sent[after_text], 0x9B, "{sent:02x?}");
    let name_id = u16::from_le_bytes([sent[after_text + 1], sent[after_text + 2]]);
    // Revival costs `level * level / 2 * 15`, capped at 50000.
    let cost = (level * level / 2 * 15).min(50_000) as u32;
    let mut expected = vec![0x9B];
    expected.extend_from_slice(&name_id.to_le_bytes());
    expected.extend_from_slice(&cost.to_le_bytes());
    let costs: Vec<usize> = sent.windows(expected.len()).enumerate().filter(|(_, window)| *window == expected.as_slice()).map(|(at, _)| at).collect();
    assert_eq!(costs, [after_text], "{sent:02x?}");
    assert_eq!(world.area.st.loot.as_ref().unwrap().inventories.iter().find_map(|inventory| inventory.hireling), None);
}

fn admit_dead_hireling(name_index: u16) -> (super::LiveWorld, [crate::multi_peer::Peer; 2], u32) {
    use super::{LiveWorld, clone_tests::player};
    use crate::{egress::frame::STATE_IN_GAME, multi_peer::{ConnectionId, Peer, PeerIdentity}};
    use d2_save::save_header::SavedHireling;

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let (first, witness) = player(1, b"Witness", 0, 0);
    let (second, mut owner) = player(2, b"Keeper", 1, 0);
    owner.hireling = Some(SavedHireling { seed: 0x1234, name_index, hireling_id: 1, experience: 100_000, dead: true });
    let [observer, entrant] = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &witness, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    world.admit(observer, first, &witness, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.flush(observer, false);
    world.admit(entrant, second, &owner, &[], None, &|_, _, _| Ok(())).unwrap();
    (world, [observer, entrant], owner.client.guid)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_existing_players_see_a_saved_dead_hireling_assigned_then_dismissed() {
    use d2_gs::d2gs_messages::ServerMessage::{AssignMerc, MercReviveCost, NpcInfo, PetUpdate};

    let (world, [observer, entrant], owner_guid) = admit_dead_hireling(3);
    let (guid, level, dead) = world.area.npc_hireling(1).unwrap();
    assert!(dead && world.area.npc_view(guid).unwrap().room.is_none());
    let updates = |peer| {
        world.queued_join_messages(peer).into_iter().filter(|m| match m {
            NpcInfo(info) => info.unit_type == 1 && info.unit_id == guid,
            AssignMerc(_) | PetUpdate(_) | MercReviveCost(_) => true,
            _ => false,
        }).collect::<Vec<_>>()
    };
    let seen = updates(observer);
    let [AssignMerc(assigned), PetUpdate(removed)] = seen.as_slice() else { panic!("{seen:?}") };
    assert_eq!((assigned.owner_id, assigned.pet_id), (owner_guid, guid));
    assert_eq!((removed.add, removed.pet_type, removed.monstats, removed.owner_id, removed.pet_id), (0, 0, 0, 0, guid));
    let received = updates(entrant);
    assert!(matches!(received.as_slice(), [NpcInfo(_), MercReviveCost(cost)]
        if u32::from(cost.name_id) == assigned.name_string && cost.cost == (level * level / 2 * 15).min(50_000) as u32), "{received:?}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn wrapped_hireling_name_survives_creation_revival_quote_and_save() {
    use d2_gs::d2gs_messages::ServerMessage::{AssignMerc, MercReviveCost};

    let (mut world, [observer, entrant], owner_guid) = admit_dead_hireling(u16::MAX);
    let first_name = world.area.st.combat.merc.tables.as_ref().unwrap().text(true, 1, 1).unwrap().name_first;
    assert!(first_name > 0);
    assert!(world.queued_join_messages(observer).iter().any(|m| matches!(m,
        AssignMerc(a) if a.owner_id == owner_guid && a.name_string == u32::from(first_name)
    )));
    assert!(world.queued_join_messages(entrant).iter().any(|m| matches!(m,
        MercReviveCost(cost) if cost.name_id == first_name - 1
    )));
    let (header, _) = world.save_state(entrant).pets.unwrap().merc.unwrap();
    assert_eq!((header.name_index, header.dead), (u16::MAX, true));
}

/// A restored right-hand javelin stack supplies the Amazon's combat weapon and matching attack
/// animation for throws, damage and stack reloads.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_installs_the_combat_arms_of_the_carried_items() {
    use std::sync::Arc;

    use crate::{
        egress::{frame::Client, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};
    use crate::item::{equip::body, ground::Loot};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let client = Client {
        guid: 1,
        unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let mut player = LivePlayer {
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
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
    let loot_data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let mut probe = Loot::new(loot_data, 1);
    let guid = probe.place(&mut crate::path::CollisionMap::default(), *b"jav ", (100, 100), 1, true, None).unwrap();
    let index = probe.find(guid).unwrap();
    let mut javelin = probe.take_from_ground(&mut crate::path::CollisionMap::default(), index);
    javelin.place_on_body(body::RIGHT_ARM);
    let class_id = javelin.class_id;
    probe.inventory(0).items.push(javelin);
    let list = probe.carried_item_list(0);
    let mut archives = crate::data_source::DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let save = character.write_with_carried(&character.empty_save("Encounter", 0, true).unwrap(), true, &list, 0, 0).unwrap();
    let (range, records) = character.player_items(&save).unwrap();
    player.items = Some((records, save[range].to_vec()));

    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    let restored = world.area.st.loot.as_mut().unwrap().inventory(0).items.iter().find(|item| item.class_id == class_id).expect("the restored javelin").guid;
    let unit = world.area.st.units.iter().find(|unit| unit.client == Some(0)).expect("the player unit").id;
    let arms = world.area.st.combat.arms.get(&unit).expect("the installed arms");
    assert_eq!(arms.weapon.as_ref().map(|weapon| weapon.guid), Some(restored));
    assert!(arms.other.is_none());
    let anim = world.area.st.combat.player_anim.as_ref().expect("the AnimData records");
    let expected = crate::monster::live::combat::tables::arms(&anim.0, 0, arms.weapon.clone(), None);
    assert_eq!(arms.weapon_anim_class, expected.weapon_anim_class);
    assert_ne!(arms.weapon_anim_class, 0, "a javelin is not hand to hand");
}

/// Restore the saved Iron Golem item without a room, then move it to the Necromancer during
/// placement. The skill allows casting in town, so the summoned golem wears the item.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_restores_the_saved_iron_golem_in_town() {
    use std::sync::Arc;

    use crate::{
        egress::{frame::Client, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};
    use crate::item::{generate::mode, ground::Loot};
    use crate::monster::ai::UNIT_MONSTER;

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let vitals = PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, mana: 200 << 8, max_mana: 200 << 8, ..PlayerVitals::default() };
    let client = Client { guid: 1, class: 2, unit: Some(vitals), party_id: crate::egress::frame::NO_PARTY, ..Client::default() };
    let mut player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 15,
        dexterity: 25,
        vitality: 15,
        energy: 25,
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
        skills: vec![(90, 4)],
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
    // A short sword (a metal base: items bitfield1 bit 1) as the saved golem record.
    let loot_data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let mut probe = Loot::new(Arc::clone(&loot_data), 1);
    let guid = probe.place(&mut crate::path::CollisionMap::default(), *b"ssd ", (100, 100), 1, true, None).unwrap();
    let index = probe.find(guid).unwrap();
    let mut sword = probe.take_from_ground(&mut crate::path::CollisionMap::default(), index);
    let class_id = sword.class_id;
    assert_ne!(loot_data.tables.item(class_id).unwrap().bitfield1() & 2, 0, "a metal base");
    sword.mode = mode::CONTAINER;
    sword.page = 0;
    sword.pos = (0, 0);
    probe.inventory(0).items.push(sword);
    let list = probe.carried_item_list(0);
    let mut archives = crate::data_source::DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let save = character.write_with_carried(&character.empty_save("Encounter", 2, true).unwrap(), true, &list, 0, 0).unwrap();
    let (list, records) = character.player_items(&save).unwrap();
    // After an empty corpse block, write `jf` without hireling items, then `kf`, a presence byte of
    // 1 and the golem item.
    let mut tail = save[..list.end].to_vec();
    tail.extend_from_slice(b"JM\0\0jfkf\x01");
    tail.extend_from_slice(&save[list.start + 4..list.end]);
    let tables = &character.validation.item_tables;
    let params = d2_save::layout::item_lists::Params { mercenary: false, expansion: true };
    let read = |bytes: &[u8]| {
        let sections = d2_save::item_save::read_item_section_records(bytes, list.start, &params, tables).unwrap();
        super::saved_expansion_items(&sections)
    };
    let (hireling_items, golem) = read(&tail);
    assert!(hireling_items.is_empty());
    let golem = golem.expect("the saved golem record");
    assert_eq!(golem, records[0]);
    let mut absent = tail[..list.end + 8].to_vec();
    absent.push(0);
    assert_eq!(read(&absent), (Vec::new(), None));
    player.golem = Some(golem);

    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    let st = &world.area.st;
    let owner = st.units.iter().find(|unit| unit.client == Some(0)).expect("the player unit").id;
    assert_eq!(st.combat.skill_levels.get(&owner).and_then(|levels| levels.get(&90)), Some(&4));
    let golems: Vec<_> = st.combat.summon.items.iter().filter(|(_, items)| items.iter().any(|item| item.code == u32::from_le_bytes(*b"ssd "))).map(|(&unit, _)| unit).collect();
    assert_eq!(golems.len(), 1, "one golem wears the saved sword; log {:?}", st.combat.merc.log);
    let golem = &st.units[golems[0] as usize];
    assert_eq!(golem.kind, UNIT_MONSTER);
    let (player_pos, golem_pos) = (st.units[owner as usize].pos, golem.pos);
    assert!(player_pos.0.abs_diff(golem_pos.0) <= 4 && player_pos.1.abs_diff(golem_pos.1) <= 4, "{player_pos:?} {golem_pos:?}");
    // The item left the room-less ground list; nothing targets it any more.
    let loot = st.loot.as_ref().unwrap();
    assert!(loot.items.iter().all(|ground| ground.item.class_id != class_id || ground.room.is_some()));
    assert!(st.combat.summon.item_target.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_iron_golem_assignment_follows_each_clients_room_update_order() {
    use super::{LiveWorld, clone_tests::player, itemtail_tests::carried};
    use crate::{
        egress::frame::STATE_IN_GAME,
        item::{generate::{PAGE_NONE, flag, mode}, ground::Loot},
        monster::{ai::UNIT_MONSTER, live::{EVENT_AI_THINK, combat::merc_load::{PETTYPE_GOLEM, SKILL_IRON_GOLEM}}},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
        unit_timers::TimerFamily,
    };
    use d2_gs::{
        d2gs_messages::ServerMessage::{AddState, AllyPartyInfo, AssignNpc, CreatePlayer, DelayedState, GameEvent, ItemOwned, LoadComplete, NpcAction, PetUpdate, PlayerJoined, SetState},
        monsters::{MonsterClassId, decode_assign_bits},
        unit_states::{StateMessage, decode_state_message},
    };

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let (first, witness) = player(1, b"Witness", 2, 0);
    let (second, mut keeper) = player(2, b"Keeper", 2, 0);
    let [observer, entrant] = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &witness, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    world.admit(observer, first, &witness, &[], None, &|_, _, _| Ok(())).unwrap();
    for _ in 0..50 {
        world.frame(world.game.frame + 1, Default::default()).unwrap();
        world.flush(observer, false);
        if world.game.clients[0].connection_state == STATE_IN_GAME {
            break;
        }
    }
    assert_eq!(world.game.clients[0].connection_state, STATE_IN_GAME);

    let mut loot = Loot::new(world.area.st.loot.as_ref().unwrap().data.clone(), 1);
    let mut sword = carried(&mut loot, *b"ssd ", mode::EQUIPMENT, PAGE_NONE, (4, 0));
    sword.body_loc = 4;
    let list = loot.golem_item_list(&sword);
    let mut records = d2_save::item_save::read_item_list(&list, &mut 0, loot.data.item_save.as_ref().unwrap()).unwrap();
    keeper.golem = Some(records.pop().expect("saved golem sword"));
    keeper.skills.push((SKILL_IRON_GOLEM, 4));
    world.admit(entrant, second, &keeper, &[], None, &|_, _, _| Ok(())).unwrap();
    let st = &world.area.st;
    let owner = st.units.iter().find(|u| u.client == Some(1)).unwrap();
    let guid = st.combat.summon.pets[&owner.id][PETTYPE_GOLEM].pets[0];
    let id = st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
    let think = |world: &LiveWorld| world.area.timers.pending_frame(TimerFamily::Monster, &id, EVENT_AI_THINK);
    let due = think(&world);
    assert_eq!(due, world.game.frame as i32 + 25);

    let events = |world: &LiveWorld, peer| {
        world.queued_join_messages(peer).into_iter().filter_map(|m| Some(match m {
            PetUpdate(p) if p.pet_id == guid => {
                assert_eq!((p.add, p.pet_type, p.monstats, p.owner_id), (1, 3, 291, keeper.client.guid));
                "pet"
            }
            AllyPartyInfo(a) if a.is_player == 0 && a.unit_id == guid as i32 => "life",
            AssignNpc(n) if n.unit_id == guid => {
                let bits = decode_assign_bits(MonsterClassId(n.class_id), &n.bits, None);
                assert_eq!((bits.mode, bits.stored_owner), (8, None));
                "assign"
            }
            AddState(ref s) if s.unit_type == 1 && s.unit_id == guid => {
                let width = |id| crate::monster::states::send_width(&world.area.st.rules.states, id);
                let (StateMessage::All { states, .. }, _) = decode_state_message(&m.encode(), width).unwrap()
                    else { panic!("expected state snapshot") };
                assert_eq!(states.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [36, 105], "Thorns and alignment");
                "states"
            }
            DelayedState(s) if s.unit_type == 1 && s.unit_id == guid => "delayed",
            SetState(s) if s.unit_type == 1 && s.unit_id == guid => "delta",
            NpcAction(a) if a.unit_id == guid => "mode",
            ItemOwned(i) if i.owner_type == 1 && i.owner_id == guid => {
                assert_eq!((i.action, i.component), (crate::item::serialize::action::EQUIP, 5));
                "item"
            }
            LoadComplete(_) => "ready",
            PlayerJoined(p) if p.unit_id == keeper.client.guid => "roster",
            GameEvent(e) if e.event_type == 2 => "join",
            CreatePlayer(p) if peer == observer && p.unit_id == keeper.client.guid => "owner",
            _ => return None,
        })).collect::<Vec<_>>()
    };
    assert_eq!(events(&world, observer), ["pet"]);
    assert_eq!(events(&world, entrant), ["pet", "life"]);
    world.frame(world.game.frame + 1, Default::default()).unwrap();
    assert_eq!(think(&world), due);
    assert_eq!(events(&world, entrant), ["pet", "life", "assign", "states", "mode", "item", "mode", "ready", "roster", "pet", "join"]);
    assert_eq!(events(&world, observer), ["pet", "roster", "pet", "join", "assign", "states", "mode", "item", "mode", "owner"]);

    // Compare each client's queued assignment with a fresh reveal after the room update.
    for (index, peer) in [observer, entrant].into_iter().enumerate() {
        world.area.reveal_monster(&mut world.game, index, id as usize);
        let swords = world.queued_join_messages(peer).into_iter().filter_map(|m| {
            let ItemOwned(ref item) = m else { return None };
            if item.owner_type != 1 || item.owner_id != guid {
                return None;
            }
            let (equip, _) = d2_items::items::decode_item_packet(&m.encode()).unwrap().unwrap();
            Some((item.item_id, equip.item.flags.unwrap().0))
        }).collect::<Vec<_>>();
        let &[(sword, initial), later] = swords.as_slice() else { panic!("expected two sword reveals, got {swords:?}") };
        assert_ne!(initial & flag::RELOAD, 0);
        assert_eq!(later, (sword, initial & !flag::RELOAD));
    }
}

/// Start trade within eight subtiles, offer gold, accept on both sides and process timer 13. A
/// second trade ends when the partner leaves.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_trades_gold_between_two_players_in_town() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let player = |guid: u32, name: &[u8], gold: i32| {
        let client = Client {
            guid,
            char_name: name.to_vec(),
            // Carried gold is capped at 10000 per level.
            level: 1,
            unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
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
            gold,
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
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        }
    };
    let (first, second) = (player(1, b"Seller", 1000), player(2, b"Buyer", 0));
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &first, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    for (peer, player) in peers.iter().zip([&first, &second]) {
        world.admit(*peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    let mut frame = world.game.frame;
    let mut step = |world: &mut LiveWorld, frames: u32| {
        for _ in 0..frames {
            frame += 1;
            world.frame(frame, BTreeMap::new()).unwrap();
        }
    };
    step(&mut world, 1);
    let sent = |world: &mut LiveWorld, seat: usize| -> Vec<u8> { world.flush(peers[seat], false).concat() };
    let has = |bytes: &[u8], packet: &[u8]| bytes.windows(packet.len()).any(|window| window == packet);
    let gold = |world: &mut LiveWorld, seat: usize| world.area.st.loot.as_mut().unwrap().inventory(seat).gold;
    let interact = |world: &mut LiveWorld, seat: usize| world.area.st.loot.as_mut().unwrap().inventory(seat).interact;
    let click = |button: u16, gold: u32| {
        let mut packet = vec![0x4F];
        packet.extend_from_slice(&button.to_le_bytes());
        packet.extend_from_slice(&((gold >> 16) as u16).to_le_bytes());
        packet.extend_from_slice(&(gold as u16).to_le_bytes());
        packet
    };
    let interact_with = |guid: u32| {
        let mut packet = vec![0x16];
        packet.extend_from_slice(&0u32.to_le_bytes());
        packet.extend_from_slice(&guid.to_le_bytes());
        packet.extend_from_slice(&0u32.to_le_bytes());
        packet
    };
    for seat in 0..2 {
        sent(&mut world, seat);
    }

    // The request: 0x77 0 to the initiator, 0x77 1 to the target, both interacting.
    world.apply(peers[0], &interact_with(2));
    assert!(has(&sent(&mut world, 0), &[0x77, 0]));
    assert!(has(&sent(&mut world, 1), &[0x77, 1]));
    assert_eq!((interact(&mut world, 0), interact(&mut world, 1)), (Some((0, 2)), Some((0, 1))));
    // A busy target: the second request is ignored (the initiator is interacting).
    world.apply(peers[0], &interact_with(2));
    assert!(sent(&mut world, 0).is_empty());

    // The target accepts the request: 0x77 6 to both, then 0x78 with the partner's name and GUID.
    world.apply(peers[1], &click(3, 0));
    let mut buyer_name = [0u8; 16];
    buyer_name[..5].copy_from_slice(b"Buyer");
    let mut accepted = vec![0x78];
    accepted.extend_from_slice(&buyer_name);
    accepted.extend_from_slice(&2u32.to_le_bytes());
    let seller = sent(&mut world, 0);
    assert!(has(&seller, &[0x77, 6]) && has(&seller, &accepted), "{seller:02x?}");
    assert!(has(&sent(&mut world, 1), &[0x77, 6]));

    // The seller offers 300 gold (0x79 to the partner, then to itself), both accept.
    world.apply(peers[0], &click(8, 300));
    world.apply(peers[0], &click(4, 0));
    assert!(has(&sent(&mut world, 1), &[0x77, 5]));
    world.apply(peers[1], &click(4, 0));
    let (seller, buyer) = (sent(&mut world, 0), sent(&mut world, 1));
    assert!(has(&seller, &[0x77, 0x0d]) && has(&buyer, &[0x77, 0x0d]), "{seller:02x?} {buyer:02x?}");
    assert_eq!((gold(&mut world, 0), gold(&mut world, 1)), (700, 300));
    assert_eq!((interact(&mut world, 0), interact(&mut world, 1)), (None, None));
    // The vitals pass sends the new gold once its ticker forces an update: a raise from 0 to
    // 300 does not fit the one-byte 0x19, so it is the 0x1E 14 word.
    let mut buyer = Vec::new();
    for _ in 0..0x15 {
        step(&mut world, 1);
        buyer.extend(world.flush(peers[1], true).concat());
        if has(&buyer, &[0x1E, 14, 0x2C, 0x01]) {
            break;
        }
    }
    assert!(has(&buyer, &[0x1E, 14, 0x2C, 0x01]), "{buyer:02x?}");

    // A new request within five seconds of acceptance gets 0x5A type 9.
    step(&mut world, 10);
    for seat in 0..2 {
        sent(&mut world, seat);
    }
    world.apply(peers[1], &interact_with(1));
    let buyer = sent(&mut world, 1);
    assert!(has(&buyer, &[0x5A, 9, 0]), "{buyer:02x?}");
    assert_eq!(interact(&mut world, 1), None);

    // After 5 s a request starts again; the target's departure cancels it for the initiator.
    step(&mut world, 125);
    for seat in 0..2 {
        sent(&mut world, seat);
    }
    world.apply(peers[1], &interact_with(1));
    assert!(has(&sent(&mut world, 1), &[0x77, 0]));
    world.depart(peers[0], crate::multi_peer::LiveDeparture::Left);
    // Send 0x5C before canceling trade and announce the voluntary departure afterward.
    let buyer = sent(&mut world, 1);
    let at = |packet: &[u8]| buyer.windows(packet.len()).position(|window| window == packet);
    let (left, abort, event) = (at(&[0x5C, 1, 0, 0, 0]), at(&[0x77, 0x0c]), at(&[0x5A, 3, 4, 0, 0, 0, 0, 0, b'S']));
    assert!(left.is_some() && left < abort && abort < event, "{buyer:02x?}");
    assert_eq!(interact(&mut world, 1), None);
}

/// Remaining players get the departing GUID in 0x5C. A timeout or dropped connection announces type
/// 0 before cleanup. A voluntary departure announces type 3 afterward.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_announces_each_departure_to_the_remaining_players() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, LiveDeparture, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let player = |guid: u32, name: &[u8], account: &[u8]| {
        let client = Client {
            guid,
            char_name: name.to_vec(),
            account: account.to_vec(),
            level: 1,
            unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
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
            quest_record: [0; 48],
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        }
    };
    let names: [&[u8]; 4] = [b"Stay", b"Idle", b"Quit", b"Drop"];
    // Realm accounts reach 31 bytes; the event keeps the first 15 and a NUL.
    let accounts: [&[u8]; 4] = [b"stayacct", b"idle_account_of_31_bytes_length", b"quit-acct", b"dropacct"];
    let players: Vec<LivePlayer> =
        (1..=4).zip(names).zip(accounts).map(|((guid, name), account)| player(guid, name, account)).collect();
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &players[0], crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2, 3, 4].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    for (peer, player) in peers.iter().zip(&players) {
        world.admit(*peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    let frame = world.game.frame + 1;
    world.frame(frame, BTreeMap::new()).unwrap();
    let sent = |world: &mut LiveWorld, seat: usize| -> Vec<u8> { world.flush(peers[seat], false).concat() };
    for seat in 0..4 {
        sent(&mut world, seat);
    }
    let event = |message_type: u8, name: &[u8], account: &[u8]| {
        let mut packet = vec![0x5A, message_type, 4, 0, 0, 0, 0, 0];
        let mut name1 = [0u8; 16];
        name1[..name.len()].copy_from_slice(name);
        let mut name2 = [0u8; 16];
        name2[..account.len()].copy_from_slice(account);
        packet.extend_from_slice(&name1);
        packet.extend_from_slice(&name2);
        packet
    };
    let at = |bytes: &[u8], packet: &[u8]| bytes.windows(packet.len()).position(|window| window == packet);

    // The idle watchdog: the event, then 0x5C with GUID 2, to every remaining player.
    world.depart(peers[1], LiveDeparture::Disconnected(crate::multi_peer::DISCONNECT_TIMED_OUT));
    for seat in [0, 2, 3] {
        let bytes = sent(&mut world, seat);
        let (timed_out, left) = (at(&bytes, &event(0, b"Idle", b"idle_account_of")), at(&bytes, &[0x5C, 2, 0, 0, 0]));
        assert!(timed_out.is_some() && timed_out < left, "seat {seat}: {bytes:02x?}");
    }
    // A leave request: 0x5C with GUID 3, then the event.
    world.depart(peers[2], LiveDeparture::Left);
    for seat in [0, 3] {
        let bytes = sent(&mut world, seat);
        let (left, event) = (at(&bytes, &[0x5C, 3, 0, 0, 0]), at(&bytes, &event(3, b"Quit", b"quit-acct")));
        assert!(left.is_some() && left < event, "seat {seat}: {bytes:02x?}");
    }
    // A dropped connection: the type 0 event without the account, then 0x5C with GUID 4.
    world.depart(peers[3], LiveDeparture::Dropped);
    let bytes = sent(&mut world, 0);
    let (dropped, left) = (at(&bytes, &event(0, b"Drop", b"")), at(&bytes, &[0x5C, 4, 0, 0, 0]));
    assert!(dropped.is_some() && dropped < left, "{bytes:02x?}");
    assert!((0..=3).all(|message_type| at(&bytes, &event(message_type, b"Drop", b"dropacct")).is_none()), "{bytes:02x?}");
}

/// A late joiner's 0x53 reports the act's current cycle, elapsed ticks and eclipse.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_join_carries_the_act_environment_time() {
    use std::{cell::RefCell, collections::BTreeMap};

    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let player = |guid: u32, name: &[u8]| LivePlayer {
        native_items: None,
        client: Client {
            guid,
            char_name: name.to_vec(),
            level: 1,
            unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
            ..Client::default()
        },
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
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let (first, second) = (player(1, b"First"), player(2, b"Second"));
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &first, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    let load: RefCell<Vec<ServerMessage>> = RefCell::new(Vec::new());
    let capture = |_: &mut Client, messages: &[ServerMessage], _: Option<usize>| {
        load.borrow_mut().extend_from_slice(messages);
        Ok(())
    };
    let timer = |messages: &[ServerMessage]| {
        messages.iter().find_map(|message| match message {
            ServerMessage::ActTimer(timer) => Some(timer.clone()),
            _ => None,
        })
    };

    world.admit(peers[0], first.client.clone(), &first, &[], None, &capture).unwrap();
    let fresh = world.act_slot(0).env.time_of_day();
    assert_eq!(timer(&load.borrow()), Some(s2c::ActTimer { index: fresh.cycle_index, ticks: fresh.ticks, eclipse: u8::from(fresh.eclipse) }));
    world.game.clients[0].connection_state = STATE_IN_GAME;
    for _ in 0..31 {
        let frame = world.game.frame + 1;
        world.frame(frame, BTreeMap::new()).unwrap();
    }
    let running = world.act_slot(0).env.time_of_day();
    assert!(running.ticks > fresh.ticks, "the frames advance the act's environment: {fresh:?} -> {running:?}");

    load.borrow_mut().clear();
    world.admit(peers[1], second.client.clone(), &second, &[], None, &capture).unwrap();
    let joined = timer(&load.borrow()).expect("the join's 0x53");
    assert_eq!(joined, s2c::ActTimer { index: running.cycle_index, ticks: running.ticks, eclipse: u8::from(running.eclipse) });
}

/// Beyond eight subtiles, walk toward the player first. Observers see 0x10 and the trade request
/// waits until arrival.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_walks_to_a_far_player_and_requests_the_trade() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let player = |guid: u32, name: &[u8]| {
        let client = Client {
            guid,
            char_name: name.to_vec(),
            level: 1,
            unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, stamina: 100 << 8, max_stamina: 100 << 8, ..PlayerVitals::default() }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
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
            quest_record: [0; 48],
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        }
    };
    let (first, second) = (player(1, b"Walker"), player(2, b"Target"));
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &first, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    for (peer, player) in peers.iter().zip([&first, &second]) {
        world.admit(*peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    let mut frame = world.game.frame;
    let mut step = |world: &mut LiveWorld| {
        frame += 1;
        world.frame(frame, BTreeMap::new()).unwrap();
    };
    let pos = |world: &LiveWorld, seat: usize| world.area.st.units.iter().find(|unit| unit.client == Some(seat)).unwrap().pos;
    let has = |bytes: &[u8], packet: &[u8]| bytes.windows(packet.len()).any(|window| window == packet);
    step(&mut world);
    // The target runs to an open cell 12 to 20 subtiles away (0x03).
    let start = pos(&world, 1);
    let mut moved = false;
    'search: for dx in [14i32, -14, 0] {
        for dy in [0i32, 14, -14] {
            if dx == 0 && dy == 0 {
                continue;
            }
            let goal = (start.0 + dx, start.1 + dy);
            let mut run = vec![0x03];
            run.extend_from_slice(&(goal.0 as u16).to_le_bytes());
            run.extend_from_slice(&(goal.1 as u16).to_le_bytes());
            world.apply(peers[1], &run);
            for _ in 0..60 {
                step(&mut world);
            }
            let at = pos(&world, 1);
            let far = crate::monster::live::distance_between((pos(&world, 0), 2), (at, 2));
            if far > 8 && far <= 0x32 {
                moved = true;
                break 'search;
            }
        }
    }
    assert!(moved, "no open cell beyond 8 subtiles around {start:?}");
    for seat in 0..2 {
        world.flush(peers[seat], false);
    }
    let mut interact = vec![0x16];
    interact.extend_from_slice(&0u32.to_le_bytes());
    interact.extend_from_slice(&2u32.to_le_bytes());
    interact.extend_from_slice(&0u32.to_le_bytes());
    world.apply(peers[0], &interact);
    // No trade before the walk ends.
    assert!(!has(&world.flush(peers[0], false).concat(), &[0x77, 0]));
    // 0x10: the walker (type 0, GUID 1), the Walk/Run byte, then the target (type 0, GUID 2).
    let toward = |bytes: &[u8]| {
        bytes.windows(12).any(|w| w[..6] == [0x10, 0, 1, 0, 0, 0] && w[7..] == [0, 2, 0, 0, 0])
    };
    let mut seen_move = false;
    let mut requested = false;
    for _ in 0..120 {
        step(&mut world);
        seen_move |= toward(&world.flush(peers[1], false).concat());
        if has(&world.flush(peers[0], false).concat(), &[0x77, 0]) {
            requested = true;
            break;
        }
    }
    assert!(seen_move, "the target saw no 0x10 toward it");
    assert!(requested, "no trade request after the walk; walker at {:?}, target at {:?}", pos(&world, 0), pos(&world, 1));
    assert!(crate::monster::live::distance_between((pos(&world, 0), 2), (pos(&world, 1), 2)) <= 8);
    assert!(has(&world.flush(peers[1], false).concat(), &[0x77, 1]) || world.trade.interaction(1) == Some(1));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_saves_depleted_mana_over_a_nonzero_save() {
    use std::num::NonZeroU32;

    use super::{LiveWorld, STAT_HITPOINTS, STAT_MANA, STAT_MAXHP, STAT_MAXMANA};
    use crate::{
        character::{CharacterAdmission, PreparedCharacterTables},
        data_source::DataRoot,
        multi_peer::{ConnectionId, Peer, PeerIdentity},
        save_transfer::UploadGameSpec,
    };

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let mut archives = DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: "Drained", expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let empty = tables.empty_save(spec.char_name, 0, true).unwrap();
    let stats = [(STAT_HITPOINTS, 50 << 8), (STAT_MAXHP, 50 << 8), (STAT_MANA, 7 << 8), (STAT_MAXMANA, 15 << 8)];
    let saved = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
    let unit_id = NonZeroU32::new(1).unwrap();
    let load = |bytes: &[u8]| {
        let mut admission = CharacterAdmission::from_network_save(bytes, &spec, &tables).unwrap().unwrap();
        admission.load_for_peer(unit_id).unwrap();
        let player = admission.live_player(unit_id).unwrap();
        (admission, player)
    };
    let (mut admission, player) = load(&saved);
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();
    world.admit(peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
    let unit = world.area.st.units.iter_mut().find(|unit| unit.client == Some(0)).unwrap();
    assert_eq!(unit.stat(STAT_MANA), 7 << 8);
    unit.set(STAT_MANA, 0);

    admission.set_live_save(world.save_state(peer));
    let written = admission.network_save().unwrap().unwrap();
    let (_, reloaded) = load(&written);
    let vitals = reloaded.client.unit.unwrap();
    assert_eq!((vitals.mana, vitals.max_mana), (0, 15 << 8));
}

/// Equipped life, mana and stamina bonuses raise the maxima once. Repeated frame syncs must keep
/// them stable, and unequipping must restore the exact base values.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_applies_item_modifiers_to_the_vital_maxima() {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};
    use crate::item::{
        affix::ModList,
        equip::body,
        generate::flag,
        ground::Loot,
    };

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let (base_life, base_mana, base_stamina) = (50 << 8, 20 << 8, 80 << 8);
    let client = Client {
        guid: 1,
        level: 1,
        unit: Some(PlayerVitals {
            hitpoints: base_life,
            max_life: base_life,
            mana: base_mana,
            max_mana: base_mana,
            stamina: base_stamina,
            max_stamina: base_stamina,
            ..PlayerVitals::default()
        }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let mut player = LivePlayer {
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
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &player, 1).unwrap();
    let loot_data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let mut probe = Loot::new(loot_data, 1);
    let guid = probe.place(&mut crate::path::CollisionMap::default(), *b"rin ", (100, 100), 1, true, None).unwrap();
    let index = probe.find(guid).unwrap();
    let mut ring = probe.take_from_ground(&mut crate::path::CollisionMap::default(), index);
    ring.place_on_body(body::RIGHT_RING);
    ring.flags |= flag::IDENTIFIED;
    // Replace rolled affixes with +15 life, +10 mana and +25 stamina, each shifted left eight bits.
    ring.mods = vec![ModList {
        state: 0,
        flags: 0x40,
        stats: vec![(7 << 16, 15 << 8), (9 << 16, 10 << 8), (11 << 16, 25 << 8)],
    }];
    probe.inventory(0).items.push(ring);
    let list = probe.carried_item_list(0);
    let mut archives = crate::data_source::DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let save = character.write_with_carried(&character.empty_save("VitalMod", 0, true).unwrap(), true, &list, 0, 0).unwrap();
    let (range, records) = character.player_items(&save).unwrap();
    player.items = Some((records, save[range].to_vec()));

    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let boosted = (base_life + (15 << 8), base_mana + (10 << 8), base_stamina + (25 << 8));
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!((vitals.max_life, vitals.max_mana, vitals.max_stamina), boosted, "boosted at admission");
    let mut frame = world.game.frame;
    for _ in 0..5 {
        frame += 1;
        world.frame(frame, BTreeMap::new()).unwrap();
    }
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!((vitals.max_life, vitals.max_mana, vitals.max_stamina), boosted, "stable across frames");
    // Move the right ring (slot 6) to the cursor with 0x1C.
    let mut unequip = vec![0x1C];
    unequip.extend_from_slice(&u16::from(body::RIGHT_RING).to_le_bytes());
    world.apply(peer, &unequip);
    frame += 1;
    world.frame(frame, BTreeMap::new()).unwrap();
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!((vitals.max_life, vitals.max_mana, vitals.max_stamina), (base_life, base_mana, base_stamina), "base after unequip");
}

/// A newly visible player's 0x59 is followed by a roster update (0x75) and a state list containing
/// the initial alignment.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_reveals_another_player_with_its_roster_and_state_list() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let player = |guid: u32, name: &[u8]| {
        let client = Client {
            guid,
            char_name: name.to_vec(),
            level: 1,
            party_id: crate::egress::frame::NO_PARTY,
            unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
            ..Client::default()
        };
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
            quest_record: [0; 48],
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        }
    };
    let players = [player(1, b"First"), player(2, b"Second")];
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &players[0], crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    for (peer, player) in peers.iter().zip(&players) {
        world.admit(*peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut world.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    let frame = world.game.frame + 1;
    world.frame(frame, BTreeMap::new()).unwrap();
    let first = world.flush(peers[0], false).concat();
    // The 26-byte 0x59 of GUID 2 named "Second".
    let mut name = [0u8; 16];
    name[..6].copy_from_slice(b"Second");
    let assign = (0..first.len().saturating_sub(26))
        .find(|&i| first[i] == 0x59 && first[i + 1..i + 5] == 2u32.to_le_bytes() && first[i + 6..i + 22] == name)
        .expect("the second player's 0x59 to the first");
    // GUID 2, no party (0xFFFF), level 1, no relationship flags, not partied.
    assert_eq!(first[assign + 26..assign + 39], [0x75, 2, 0, 0, 0, 0xFF, 0xFF, 1, 0, 0, 0, 0, 0], "{first:02x?}");
    let states = first.windows(6).position(|window| window == [0xAA, 0, 2, 0, 0, 0]).expect("the second player's state list");
    let states = &first[states..states + 12];
    // Alignment state 105 with value 2, then the list terminator.
    assert_eq!(states[6..], [0x0C, 0x69, 0x59, 0xF9, 0xFF, 0x1F], "{states:02x?}");
}

/// Newest-first client updates announce the join (0x5B, party list and 0x5A) before the earlier
/// player's room pass sends the new unit (0x59). Send the unit only once.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_live_world_announces_a_newcomer_before_its_unit() {
    use std::collections::BTreeMap;

    use crate::{
        egress::{frame::{Client, STATE_IN_GAME}, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };

    use super::{LivePlayer, LiveWorld};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let player = |guid: u32, name: &[u8]| {
        let client = Client {
            guid,
            char_name: name.to_vec(),
            level: 1,
            party_id: crate::egress::frame::NO_PARTY,
            unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, ..PlayerVitals::default() }),
            ..Client::default()
        };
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
            quest_record: [0; 48],
            hireling: None,
            act: 0,
            skills: Vec::new(),
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        }
    };
    let players = [player(1, b"First"), player(2, b"Second")];
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &players[0], crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    world.admit(peers[0], players[0].client.clone(), &players[0], &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let frame = world.game.frame + 1;
    world.frame(frame, BTreeMap::new()).unwrap();
    world.flush(peers[0], false);
    world.admit(peers[1], players[1].client.clone(), &players[1], &[], None, &|_, _, _| Ok(())).unwrap();
    assert!(world.game.clients[1].new_unit, "the placed player is new");
    assert!(world.flush(peers[0], false).concat().is_empty(), "the placement sends nothing to the first player");
    let mut first = Vec::new();
    for _ in 0..50 {
        let frame = world.game.frame + 1;
        world.frame(frame, BTreeMap::new()).unwrap();
        first.extend(world.flush(peers[0], false).concat());
        if world.game.clients[1].connection_state == STATE_IN_GAME {
            break;
        }
    }
    assert_eq!(world.game.clients[1].connection_state, STATE_IN_GAME, "the second player entered");
    assert!(!world.game.clients[1].new_unit, "the frame that dispatched the unit ends its new state");
    let mut name = [0u8; 16];
    name[..6].copy_from_slice(b"Second");
    let join = (0..first.len().saturating_sub(7))
        .find(|&i| first[i] == 0x5B && first[i + 3..i + 7] == 2u32.to_le_bytes())
        .expect("the second player's 0x5B to the first");
    let event = (0..first.len().saturating_sub(24))
        .find(|&i| first[i] == 0x5A && first[i + 1] == 2 && first[i + 8..i + 24] == name)
        .expect("the joined event to the first");
    let assigns: Vec<usize> = (0..first.len().saturating_sub(26))
        .filter(|&i| first[i] == 0x59 && first[i + 1..i + 5] == 2u32.to_le_bytes() && first[i + 6..i + 22] == name)
        .collect();
    assert_eq!(assigns.len(), 1, "one init: {first:02x?}");
    assert!(join < event && event < assigns[0], "0x5B {join}, 0x5A {event}, 0x59 {}: {first:02x?}", assigns[0]);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn closed_non_ladder_flag_controls_cube_recipes_and_monlvl_scaling() {
    use super::{Client, LivePlayer, LiveWorld, STATE_IN_GAME};
    use crate::egress::vitals::PlayerVitals;
    use crate::item::cube::PAGE_CUBE;
    use crate::item::drop::quality;
    use crate::item::generate::{GenContext, create_item_instance, flag as item_flag, mode as item_mode};
    use crate::multi_peer::{ConnectionId, Peer, PeerIdentity};

    let data = std::env::var_os("D2_SERVER_TEST_DATA")
        .map(std::path::PathBuf::from)
        .expect("set D2_SERVER_TEST_DATA");
    let client = Client {
        guid: 1,
        class: 1,
        char_name: b"Parity".to_vec(),
        level: 85,
        unit: Some(PlayerVitals { hitpoints: 500 << 8, max_life: 500 << 8, ..PlayerVitals::default() }),
        party_id: crate::egress::frame::NO_PARTY,
        ..Client::default()
    };
    let player = LivePlayer {
        native_items: None,
        client: client.clone(),
        strength: 40,
        dexterity: 25,
        vitality: 25,
        energy: 25,
        armor_class: 5,
        stat_points: 0,
        new_skills: 0,
        gold_bank: 0,
        saved_stats: Vec::new(),
        spoken: 0,
        intro2: 0,
        items: Some((Vec::new(), b"JM\0\0".to_vec())),
        gold: 0,
        expansion: true,
        difficulty: 2,
        ladder: false,
        quest_record: [0; 48],
        hireling: None,
        act: 0,
        skills: Vec::new(),
        golem: None,
        hands: None,
        hotkeys: None,
        hireling_items: Vec::new(),
        waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
        created: false,
        corpse: None,
    };
    let mut world = LiveWorld::create(
        &crate::data_source::DataRoot::legacy(&data),
        &player,
        crate::world::generated::COMMITTED_MAP_SEED,
    )
    .unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;

    // 1. monlvl.txt scaling follows !closed_non_ladder across closed non-ladder, ladder, and open/TCP-IP.
    assert!(world.area.st.closed_non_ladder());
    assert!(!world.area.st.rules.multiplayer);
    assert!(world.area.st.classes.iter().all(|r| !r.multiplayer));
    assert!(!world.act_slot(0).world.live_game().multiplayer);
    let non_ladder_hp = crate::monster::live::level_scaled(&world.area.st.rules, world.area.st.rules.multiplayer, 80, 1);
    assert_eq!(non_ladder_hp, crate::monster::live::level_scaled(&world.area.st.rules, false, 80, 1));

    world.set_ladder(true);
    assert!(!world.area.st.closed_non_ladder());
    assert!(world.area.st.rules.multiplayer);
    assert!(world.area.st.classes.iter().all(|r| r.multiplayer));
    assert!(world.act_slot(0).world.live_game().multiplayer);
    let ladder_hp = crate::monster::live::level_scaled(&world.area.st.rules, world.area.st.rules.multiplayer, 80, 1);
    assert_eq!(ladder_hp, crate::monster::live::level_scaled(&world.area.st.rules, true, 80, 1));
    assert!(ladder_hp.min_hp > non_ladder_hp.min_hp, "Hell ladder monlvl HP exceeds non-ladder HP");

    world.set_ladder(false);
    assert!(!world.area.st.rules.multiplayer);
    world.set_open_host(true);
    assert!(!world.area.st.closed_non_ladder());
    assert!(world.area.st.rules.multiplayer);
    assert!(world.act_slot(0).world.live_game().multiplayer);
    // Later acts built after set_open_host inherit multiplayer = true.
    world.ensure_act(1).unwrap();
    assert!(world.act_slot(1).world.live_game().multiplayer);

    // 2. Ladder-flagged cube recipes (3 Dol + Chipped Emerald -> Hel) are excluded only in closed non-ladder games.
    let load_cube_inputs = |world: &mut LiveWorld| {
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        let dol = data.tables.class_from_code(u32::from_le_bytes(*b"r14 ")).expect("Dol rune");
        let emerald = data.tables.class_from_code(u32::from_le_bytes(*b"gcg ")).expect("Chipped Emerald");
        let mut items = Vec::new();
        for (slot, class_id) in [(0, dol), (1, dol), (2, dol), (3, emerald)] {
            let ctx = GenContext {
                class_id,
                quality: quality::NORMAL,
                file_index: 0,
                flags: item_flag::IDENTIFIED,
                item_level: 1,
                pos: (slot, 0),
                item_format: 0x65,
                expansion: true,
                difficulty: 2,
                closed_non_ladder: false,
                source_class: Some(1),
                source_is_player: true,
            };
            let mut item = create_item_instance(&data.tables, loot, &ctx).expect("cube input");
            item.mode = item_mode::CONTAINER;
            item.page = PAGE_CUBE;
            item.pos = (slot, 0);
            items.push(item);
        }
        loot.inventory(0).items = items;
    };

    // Closed non-ladder: ladder-flagged recipe must not match.
    world.set_open_host(false);
    world.set_ladder(false);
    load_cube_inputs(&mut world);
    let closed_res = world.area.cube_transmute(&mut world.game, 0).expect("transmute result");
    assert!(closed_res.recipe.is_none(), "closed non-ladder must exclude ladder cube recipes");

    // Open / TCP-IP (non-ladder): ladder-flagged recipe must succeed.
    world.set_open_host(true);
    load_cube_inputs(&mut world);
    let open_res = world.area.cube_transmute(&mut world.game, 0).expect("transmute result");
    let open_recipe = open_res.recipe.expect("open/TCP-IP must allow ladder cube recipes");
    assert_ne!(world.area.st.loot.as_ref().unwrap().data.cube_recipes[open_recipe].ladder, 0);
    assert_eq!(open_res.outputs.len(), 1);
    let produced = world.area.st.loot.as_mut().unwrap().inventory(0).items.iter().find(|i| i.guid == open_res.outputs[0]).unwrap();
    assert_eq!(produced.code, u32::from_le_bytes(*b"r15 "));

    // Closed Ladder realm: ladder-flagged recipe must also succeed.
    world.set_open_host(false);
    world.set_ladder(true);
    load_cube_inputs(&mut world);
    let ladder_res = world.area.cube_transmute(&mut world.game, 0).expect("transmute result");
    assert_eq!(ladder_res.recipe, Some(open_recipe));
    assert_eq!(ladder_res.outputs.len(), 1);
}
