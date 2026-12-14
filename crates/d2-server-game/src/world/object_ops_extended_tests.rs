//! Test stairways, waygates, teleport pads, portals, obelisks, slime doors and monster chests with
//! installed data.

use std::io;

use super::{
    generated::{COMMITTED_MAP_SEED, LUT_GHOLEIN, TOWN_LEVEL, World, WorldSource},
    object_ops::{ObjectRequest, OperateContext, OperateOutcome, PlayerMove, WellHealing, operate},
    object_ops_tests::populated_world,
    tests::{GAME, installed, start},
};
use crate::object_timers::slot;

use crate::path::CollisionMap;

mod quest_chest_tests;

const DURANCE_OF_HATE_3: i32 = 102;
const PANDEMONIUM_FORTRESS: i32 = 103;
const BLOOD_MOOR: i32 = 2;

/// The operates of one player (client 0) without a key or a hand item, out of town.
fn try_operate(
    world: &mut World<'_>,
    map: &mut CollisionMap,
    guid: u32,
    has_gem: bool,
    trade_busy: bool,
) -> io::Result<OperateOutcome> {
    let mut keys = || false;
    let mut heal = |_: WellHealing| true;
    let mut context = OperateContext {
        client: 0,
        player_guid: 1,
        player_class: 0,
        hand_item: false,
        trade_busy,
        in_town: false,
        tick: 0,
        has_gem,
        consume_key: &mut keys,
        apply_well_healing: &mut heal,
    };
    world.operate_object(map, guid, &mut context)
}

fn operate_once(world: &mut World<'_>, map: &mut CollisionMap, guid: u32) -> OperateOutcome {
    try_operate(world, map, guid, false, false).unwrap()
}

/// The first objects.txt row with operate function `fn_id`.
fn class_with(world: &World<'_>, fn_id: u8) -> i32 {
    (0..1000)
        .find(|&class| world.population.object_shape(class).is_ok_and(|shape| shape.operate == fn_id))
        .unwrap_or_else(|| panic!("no objects.txt row with operate {fn_id}"))
}

/// Object `guid` takes the objects.txt row of `class` in Neutral.
fn morph(world: &mut World<'_>, guid: u32, class: i32) {
    let shape = world.population.object_shape(class).unwrap();
    let object = world.object_mut(guid).unwrap();
    object.class = class;
    object.shape = shape;
    object.mode = 0;
}

fn set_mode(world: &mut World<'_>, guid: u32, mode: u8) {
    world.object_mut(guid).unwrap().mode = mode;
}

/// Every room of the given levels, populated.
fn populate_levels(world: &mut World<'_>, map: &mut CollisionMap, levels: &[i32]) {
    let mut prev = None;
    for room in 0..world.rooms.len() {
        if !levels.contains(&world.rooms[room].level) {
            continue;
        }
        world.swap_active(map, prev, Some(room)).unwrap();
        world.init_new_rooms(map).unwrap();
        prev = Some(room);
    }
}

/// The objects of `level` whose objects.txt operate function is `fn_id`, creation order.
fn level_objects(world: &World<'_>, level: i32, fn_id: u8) -> Vec<u32> {
    world
        .objects
        .iter()
        .filter(|object| world.rooms[object.room].level == level && object.shape.operate == fn_id)
        .map(|object| object.guid)
        .collect()
}

/// Newest warp in the room.
fn room_warp(world: &World<'_>, room: usize) -> Option<u32> {
    world.warps.iter().rev().find(|warp| warp.room == room).map(|warp| warp.guid)
}

fn open_events(world: &World<'_>, guid: u32) -> Vec<u32> {
    world.object_events.iter().filter(|event| event.guid == guid && event.kind == slot::OPEN).map(|event| event.at).collect()
}

fn mode_end(world: &World<'_>, guid: u32) -> u32 {
    world.frame + world.object(guid).unwrap().shape.mode_end(1)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn stairways_waygates_and_stair_aliases_take_the_first_room_warp() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let stairway = class_with(&world, operate::USE_STAIRWAY);
    let waygate = class_with(&world, operate::USE_WAYGATE);
    let alias = class_with(&world, operate::USE_STAIR_ALIAS);

    let with_warp: Vec<u32> = world.objects.iter().filter(|o| room_warp(&world, o.room).is_some()).map(|o| o.guid).collect();
    let near_warp: Vec<u32> = world
        .objects
        .iter()
        .filter(|o| room_warp(&world, o.room).is_none())
        .filter(|o| world.adjacent(o.room).iter().any(|&near| near != o.room && room_warp(&world, near).is_some()))
        .map(|o| o.guid)
        .collect();
    let no_warp: Vec<u32> = world
        .objects
        .iter()
        .filter(|o| room_warp(&world, o.room).is_none())
        .filter(|o| world.adjacent(o.room).iter().all(|&near| near == o.room || room_warp(&world, near).is_none()))
        .map(|o| o.guid)
        .collect();
    assert!(with_warp.len() >= 3 && !near_warp.is_empty() && no_warp.len() >= 3, "objects with and without warps");

    // First use opens the stairway immediately and returns 1. The next use takes the stairs.
    let guid = with_warp[0];
    morph(&mut world, guid, stairway);
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result && outcome.player_move.is_none());
    assert_eq!(world.object(guid).unwrap().mode, 2);
    assert!(open_events(&world, guid).is_empty());
    let outcome = operate_once(&mut world, &mut map, guid);
    let warp = room_warp(&world, world.object(guid).unwrap().room).unwrap();
    assert!(outcome.result);
    assert_eq!(outcome.player_move, Some(PlayerMove::TakeStairs { warp }));
    // Operating does nothing.
    set_mode(&mut world, guid, 1);
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result && outcome.player_move.is_none());
    // An Opened stairway without a warp in its own room halts (0x40e); a neighbour's does not count.
    let guid = near_warp[0];
    morph(&mut world, guid, stairway);
    set_mode(&mut world, guid, 2);
    assert!(try_operate(&mut world, &mut map, guid, false, false).is_err());

    // A neutral waygate schedules event 1 one frame after the operating animation.
    let guid = with_warp[1];
    morph(&mut world, guid, waygate);
    let end = mode_end(&world, guid);
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result && outcome.player_move.is_none());
    assert_eq!(world.object(guid).unwrap().mode, 1);
    assert_eq!(open_events(&world, guid), vec![end]);
    set_mode(&mut world, guid, 2);
    let warp = room_warp(&world, world.object(guid).unwrap().room).unwrap();
    assert_eq!(operate_once(&mut world, &mut map, guid).player_move, Some(PlayerMove::TakeStairs { warp }));
    // Without a warp in its room, the first adjacent room's (list order) warp.
    let guid = near_warp[0];
    morph(&mut world, guid, waygate);
    set_mode(&mut world, guid, 2);
    let room = world.object(guid).unwrap().room;
    let warp = world.adjacent(room).iter().filter(|&&near| near != room).find_map(|&near| room_warp(&world, near)).unwrap();
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result);
    assert_eq!(outcome.player_move, Some(PlayerMove::TakeStairs { warp }));
    // No warp anywhere near: nothing, still 1.
    let guid = no_warp[0];
    morph(&mut world, guid, waygate);
    set_mode(&mut world, guid, 2);
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result && outcome.player_move.is_none());

    // The stair alias uses an open waygate and otherwise returns 0 without an effect.
    let guid = with_warp[2];
    morph(&mut world, guid, alias);
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(!outcome.result && outcome.player_move.is_none());
    assert_eq!(world.object(guid).unwrap().mode, 0);
    assert!(open_events(&world, guid).is_empty());
    set_mode(&mut world, guid, 2);
    let warp = room_warp(&world, world.object(guid).unwrap().room).unwrap();
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result);
    assert_eq!(outcome.player_move, Some(PlayerMove::TakeStairs { warp }));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_obelisk_needs_a_gem_the_slime_door_opens_once_and_empty_entries_do_nothing() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let obelisk = class_with(&world, operate::USE_OBELISK);
    let slime = class_with(&world, operate::OPEN_SLIME_DOOR);
    let guids: Vec<u32> = world.objects.iter().map(|o| o.guid).take(2).collect();

    // Without a gem, the obelisk returns 1 and plays only sound 0x13.
    let guid = guids[0];
    morph(&mut world, guid, obelisk);
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result);
    assert_eq!(outcome.sounds, vec![0x13]);
    assert!(outcome.packets.is_empty());
    assert_eq!((world.object(guid).unwrap().mode, world.interact_info(0)), (0, None));
    // Busy players are refused before the obelisk handler can return success.
    let outcome = try_operate(&mut world, &mut map, guid, true, true).unwrap();
    assert_eq!(outcome, OperateOutcome::default());
    assert_eq!(world.object(guid).unwrap().mode, 0);
    // With a gem: the obelisk is the interaction, mode 3, 0x58 of the obelisk with UI type 0.
    let outcome = try_operate(&mut world, &mut map, guid, true, false).unwrap();
    assert!(outcome.result && outcome.sounds.is_empty());
    let mut packet = vec![0x58];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet.extend_from_slice(&[0, 0]);
    assert_eq!(outcome.packets, vec![packet]);
    assert_eq!((world.object(guid).unwrap().mode, world.interact_info(0)), (3, Some(guid)));
    // An active interaction blocks all object operations.
    let outcome = try_operate(&mut world, &mut map, guid, true, false).unwrap();
    assert!(!outcome.result && outcome.packets.is_empty());
    assert_eq!(world.object(guid).unwrap().mode, 3);
    world.clear_interact_info(0);

    // A slime door clears collision and takes its targeting flag from Selectable[1]. Schedule event
    // 1 after the animation only if an opened mode exists. Return 1.
    let guid = guids[1];
    morph(&mut world, guid, slime);
    let shape = world.object(guid).unwrap().shape.clone();
    let end = mode_end(&world, guid);
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result);
    let object = world.object(guid).unwrap();
    assert_eq!((object.mode, object.targetable, object.stamp), (1, shape.selectable[1] != 0, None));
    assert_eq!(open_events(&world, guid), if shape.modes[2] != 0 { vec![end] } else { vec![] });
    // Past Neutral: nothing, still 1.
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(outcome.result);
    assert_eq!(world.object(guid).unwrap().mode, 1);
    assert_eq!(open_events(&world, guid).len(), usize::from(shape.modes[2] != 0));

    // Empty table entries return 0. An index beyond the 0x65 entries halts with 0xcf8.
    for (fn_id, halts) in [(35, false), (60, false), (0x64, false), (0x65, true)] {
        world.object_mut(guid).unwrap().shape.operate = fn_id;
        set_mode(&mut world, guid, 0);
        match try_operate(&mut world, &mut map, guid, false, false) {
            Ok(outcome) => {
                assert!(!halts && !outcome.result && outcome.player_move.is_none(), "operate {fn_id}");
                assert_eq!(world.object(guid).unwrap().mode, 0);
            }
            Err(_) => assert!(halts, "operate {fn_id}"),
        }
    }
    // Busy players never reach the table. For a free player even a skipped class
    // must have an in-range function index.
    for class in [0x79, 0x7a, 0x16] {
        let object = world.object_mut(guid).unwrap();
        object.class = class;
        object.shape.operate = 0x65;
        assert_eq!(try_operate(&mut world, &mut map, guid, false, true).unwrap(), OperateOutcome::default());
        assert!(try_operate(&mut world, &mut map, guid, false, false).is_err());
        world.object_mut(guid).unwrap().shape.operate = operate::ACTIVATE_SIMPLE;
        assert_eq!(operate_once(&mut world, &mut map, guid), OperateOutcome::default());
        assert_eq!(world.object(guid).unwrap().mode, 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_monster_chests_roll_their_drop_then_open_with_a_control_draw() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let chest = class_with(&world, operate::OPEN_CHEST_SPAWN_MONSTER);
    let boss = class_with(&world, operate::OPEN_BOSS_CHEST);
    let kick = class_with(&world, operate::OPEN_TRAP_CHEST_KICK);
    assert!(world.trap_monster_class(BLOOD_MOOR).is_some_and(|class| class != 0xea), "the Blood Moor's trap monster");
    // Exclude Act I's default trap monster (0xea) and rooms flagged 0x800000, which reject monster
    // spawns.
    let levels: Vec<i32> = world.rooms.iter().map(|room| room.level).collect();
    let mut trapped = std::collections::BTreeMap::new();
    for &level in &levels {
        if !trapped.contains_key(&level) {
            let class = world.trap_monster_class(level).filter(|&class| class != 0xea);
            trapped.insert(level, class);
        }
    }
    let moor: Vec<u32> = world
        .objects
        .iter()
        .filter(|o| world.rooms[o.room].level != TOWN_LEVEL && trapped[&world.rooms[o.room].level].is_some())
        .filter(|o| world.population.populated_level(o.room) != 0)
        .map(|o| o.guid)
        .collect();
    assert!(moor.len() >= 24, "wild objects: {}", moor.len());
    let mut moor = moor.into_iter();

    // Neutral monster and boss chests roll drops first and return 1. Later uses have no effect.
    for (class, is_boss) in [(chest, false), (boss, true)] {
        let guid = moor.next().unwrap();
        morph(&mut world, guid, class);
        world.object_requests.clear();
        let outcome = operate_once(&mut world, &mut map, guid);
        assert!(outcome.result);
        assert_eq!(world.object_requests, vec![ObjectRequest::MonsterChest { guid, client: 0, boss: is_boss }]);
        assert_eq!(world.object(guid).unwrap().mode, 0);
        world.object_requests.clear();
        set_mode(&mut world, guid, 1);
        assert!(operate_once(&mut world, &mut map, guid).result);
        assert!(world.object_requests.is_empty());
    }

    // An item dropped: Operating, untargetable, event 1; the control draw decides the monster.
    // The stream is stepped to a spawning draw for the first chests and to a quiet one for the
    // others, so both outcomes are checked whatever the population left in it.
    let (mut spawned, mut quiet) = (0, 0);
    for k in 0..8 {
        let guid = moor.next().unwrap();
        morph(&mut world, guid, chest);
        let keeps = world.object(guid).unwrap().shape.has_collision[1] != 0;
        let end = mode_end(&world, guid);
        let spawns = |draw: u32| (draw % 10000) & !0x1fff != 0;
        while spawns(world.population.control_seed().clone().draw()) != (k < 4) {
            world.population.control_seed().draw();
        }
        let draw = world.population.control_seed().clone().draw();
        let before = world.trap_spawns.len();
        world.finish_monster_chest(&mut map, guid, false).unwrap();
        let object = world.object(guid).unwrap();
        assert_eq!((object.mode, object.targetable), (1, false));
        if !keeps {
            assert_eq!(object.stamp, None);
        }
        assert_eq!(open_events(&world, guid), vec![end]);
        if spawns(draw) {
            assert_eq!(world.trap_spawns.len(), before + 1, "trap monster of chest {guid}");
            spawned += 1;
        } else {
            assert_eq!(world.trap_spawns.len(), before, "no trap monster for chest {guid}");
            quiet += 1;
        }
    }
    assert_eq!((spawned, quiet), (4, 4));

    // The boss chest: `draw % 0xff <= Parm[7]` spawns a unique pack, else nothing.
    for _ in 0..4 {
        let guid = moor.next().unwrap();
        morph(&mut world, guid, boss);
        let parm7 = world.object(guid).unwrap().shape.parm[7];
        let draw = world.population.control_seed().clone().draw();
        let before = world.trap_spawns.len();
        world.finish_monster_chest(&mut map, guid, true).unwrap();
        assert_eq!(world.object(guid).unwrap().mode, 1);
        if draw % 0xff > parm7 as u32 {
            assert_eq!(world.trap_spawns.len(), before, "no pack for boss chest {guid}");
        }
    }

    // A kick starts opening, disables targeting and clears collision. The first draw can spawn a
    // monster. With no spawn, the next draw modulo 100 rolls loot at 0x14 or below. Spawns consume
    // additional draws. Arm event 1 and return 0.
    let (mut rolled, mut kept) = (0, 0);
    for guid in moor.by_ref().take(10) {
        morph(&mut world, guid, kick);
        let end = mode_end(&world, guid);
        let mut probe = world.population.control_seed().clone();
        let (first, second) = (probe.draw(), probe.draw());
        let before = world.trap_spawns.len();
        world.object_requests.clear();
        let outcome = operate_once(&mut world, &mut map, guid);
        assert!(!outcome.result);
        assert_eq!(outcome.kick, Some(guid));
        let object = world.object(guid).unwrap();
        assert_eq!((object.mode, object.targetable, object.stamp), (1, false, None));
        assert_eq!(open_events(&world, guid), vec![end]);
        let drops = world.object_requests.iter().filter(|r| matches!(r, ObjectRequest::ChestDrops { guid: g, client: Some(0), count: 1, quality: -1, retry_magic: false } if *g == guid)).count();
        if (first % 10000) & !0x1fff == 0 {
            assert_eq!(world.trap_spawns.len(), before);
            assert_eq!(drops, usize::from(second % 100 <= 0x14), "chest {guid}");
            if drops == 1 { rolled += 1 } else { kept += 1 }
        } else {
            assert_eq!(world.trap_spawns.len(), before + 1);
        }
        // Past Neutral: nothing.
        let outcome = operate_once(&mut world, &mut map, guid);
        assert_eq!((outcome.result, outcome.kick), (false, None));
    }
    let _ = (rolled, kept);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_arcane_sanctuary_pads_and_portals_and_the_duriel_portal() {
    let mut archives = installed();
    let (source, stage) = WorldSource::generate_act2(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    populate_levels(&mut world, &mut map, &[LUT_GHOLEIN, 52, 54, 74]);

    // The pad targets the first matching pad in its room, then searches neighbors. It stays in
    // place and returns 0.
    let pads = level_objects(&world, 74, operate::USE_TELEPORT_PAD);
    assert!(pads.len() >= 2, "Arcane Sanctuary pads: {pads:?}");
    let mut hops = 0;
    for &pad in &pads {
        let (room, class, mode) = {
            let object = world.object(pad).unwrap();
            (object.room, object.class, object.mode)
        };
        let other = |world: &World<'_>, near: usize| {
            world.room_objects(near).into_iter().find(|o| o.guid != pad && o.class == class).map(|o| o.position)
        };
        let expected = other(&world, room).map(|position| (room, position)).or_else(|| {
            world.adjacent(room).iter().filter(|&&near| near != room).find_map(|&near| other(&world, near).map(|p| (near, p)))
        });
        let outcome = operate_once(&mut world, &mut map, pad);
        assert!(!outcome.result);
        assert_eq!(world.object(pad).unwrap().mode, mode);
        assert_eq!(outcome.player_move, expected.map(|(room, position)| PlayerMove::WarpToObject { room, position }));
        hops += usize::from(expected.is_some());
    }
    assert!(hops > 0, "a pad has a partner");

    // Activation schedules event 1 and returns 0. Later uses lead to Palace Cellar 3 (type 0) or
    // the Sanctuary (type 0xb).
    for (from_level, level, spawn_type) in [(74, 54, 0), (54, 74, 0xb)] {
        let portals = level_objects(&world, from_level, operate::ARCANE_SANCTUARY_PORTAL);
        let &[guid] = portals.as_slice() else { panic!("level {from_level} portals: {portals:?}") };
        let portal = world.object(guid).unwrap();
        assert_eq!((portal.class, portal.shape.init, portal.mode), (298, 29, 0));
        let expected = PlayerMove::ArcanePortal { level, spawn_type, from_level };
        let end = mode_end(&world, guid);
        let outcome = operate_once(&mut world, &mut map, guid);
        assert!(!outcome.result && outcome.player_move.is_none());
        assert_eq!(world.object(guid).unwrap().mode, 1);
        assert_eq!(open_events(&world, guid), vec![end]);
        for mode in [1, 2] {
            set_mode(&mut world, guid, mode);
            let outcome = operate_once(&mut world, &mut map, guid);
            assert!(!outcome.result);
            assert_eq!(outcome.player_move, Some(expected), "level {from_level} mode {mode}");
        }
    }
    // Palace Cellar 1 has a waypoint. Even a misplaced open portal must not travel from here.
    assert!(level_objects(&world, 52, operate::ARCANE_SANCTUARY_PORTAL).is_empty());
    let guid = level_objects(&world, 52, operate::WAYPOINT)[0];
    let class = class_with(&world, operate::ARCANE_SANCTUARY_PORTAL);
    morph(&mut world, guid, class);
    set_mode(&mut world, guid, 2);
    assert_eq!(operate_once(&mut world, &mut map, guid).player_move, None);

    // Set portal flags with mask 5. Class 100 leads to Duriel's Lair (73), class 0x179 uses the
    // shrine byte and other classes halt with 0xfcd.
    let guids: Vec<u32> = world.objects.iter().map(|o| o.guid).take(3).collect();
    let row = class_with(&world, operate::ACTIVATE_PORTAL_OBJECT);
    for (guid, class, shrine, level) in [(guids[0], 100, 0, Some(73)), (guids[1], 0x179, 0x2c, Some(0x2c)), (guids[2], 0, 0, None)] {
        morph(&mut world, guid, row);
        let object = world.object_mut(guid).unwrap();
        object.class = class;
        object.shrine = shrine;
        object.portal_flags = 0x10;
        match level {
            Some(level) => {
                let outcome = operate_once(&mut world, &mut map, guid);
                assert!(!outcome.result);
                assert_eq!(outcome.player_move, Some(PlayerMove::SpawnInLevel { level }));
                assert_eq!(world.object(guid).unwrap().portal_flags, 0x15);
            }
            None => assert!(try_operate(&mut world, &mut map, guid, false, false).is_err()),
        }
    }

    // The first Act II trap family starts at 0x60.
    let act2: Vec<(i32, i32)> = world
        .population
        .wild
        .iter()
        .filter_map(|wild| {
            let fields = wild.region.fields.iter().take(wild.region.counter);
            let first = fields.map(|field| i32::from(field.class as i16)).next()?;
            (0x60..0x65).contains(&first).then_some((wild.id, first))
        })
        .collect();
    assert!(!act2.is_empty(), "an Act II level whose first monster is of the 0x60 table");
    for (level, _) in act2 {
        assert_eq!(world.trap_monster_class(level), Some(0x60), "level {level}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_durance_red_portal_asks_the_quest_side_past_neutral() {
    let mut archives = installed();
    let (source, stage) = WorldSource::generate_act3(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    populate_levels(&mut world, &mut map, &[DURANCE_OF_HATE_3]);
    // The preset red portal (objects.txt row 342) of the third level.
    let portals = level_objects(&world, DURANCE_OF_HATE_3, operate::PORTAL_TO_ACT4);
    assert_eq!(portals.iter().map(|&guid| world.object(guid).unwrap().class).collect::<Vec<_>>(), vec![342]);
    let guid = portals[0];
    set_mode(&mut world, guid, 0);
    world.object_requests.clear();
    let outcome = operate_once(&mut world, &mut map, guid);
    assert!(!outcome.result && outcome.player_move.is_none());
    assert!(world.object_requests.is_empty());
    for mode in [1, 2] {
        set_mode(&mut world, guid, mode);
        let outcome = operate_once(&mut world, &mut map, guid);
        assert!(!outcome.result && outcome.player_move.is_none());
        assert_eq!(
            std::mem::take(&mut world.object_requests),
            vec![ObjectRequest::QuestOperate { guid, client: 0, operate_fn: operate::PORTAL_TO_ACT4 }]
        );
    }
}

#[test]
fn the_red_portal_needs_the_guardian_and_opens_the_fortress_from_the_third_durance() {
    use crate::quest::{Quests, Request, qs, real};
    let game = |level: i32| {
        let mut q = Quests::new(0x2468_ACE1, false, 0);
        q.add_player(0, 1, 4, 0xFFFF, [0; 48]);
        q.players[0].level = Some(level);
        q.players[0].room = Some(1);
        q.picked = true;
        q
    };
    // Without The Guardian: nothing.
    let mut q = game(DURANCE_OF_HATE_3);
    super::object_effects::portal_to_act4(&mut q, 0, 0, DURANCE_OF_HATE_3);
    assert!(q.requests.is_empty() && !q.qget(0, real::ABLE_ACT4, qs::COMPLETED));
    // Completing The Guardian triggers the act change hook. From Durance 3 it also enables the
    // Pandemonium Fortress waypoint and enters town.
    for state in [qs::COMPLETED, qs::JUST_COMPLETED] {
        let mut q = game(DURANCE_OF_HATE_3);
        q.qset(0, real::GUARDIAN, state);
        super::object_effects::portal_to_act4(&mut q, 0, 0, DURANCE_OF_HATE_3);
        assert!(q.qget(0, real::ABLE_ACT4, qs::COMPLETED));
        assert_eq!(
            q.requests,
            vec![
                Request::EnableWaypoint { client: 0, level: PANDEMONIUM_FORTRESS },
                Request::InitLevel { client: 0, level: PANDEMONIUM_FORTRESS },
            ]
        );
    }
    // Another level: the act change hook only.
    let mut q = game(DURANCE_OF_HATE_3 - 1);
    q.qset(0, real::GUARDIAN, qs::COMPLETED);
    super::object_effects::portal_to_act4(&mut q, 0, 0, DURANCE_OF_HATE_3 - 1);
    assert!(q.requests.is_empty());
}

#[test]
fn the_outer_steppes_gate_updates_the_registered_durance_objects_without_travel() {
    use crate::quest::{Quests, Request, Target, a3q6, qs, real, unit};

    let mut q = Quests::new(0x2468_ace1, false, 0);
    q.add_player(0, 1, 4, 0xffff, [0; 48]);
    q.qset(0, real::GUARDIAN, qs::COMPLETED);
    let gate = Target { guid: 10, class: 342, unit_type: unit::OBJECT, ..Target::default() };
    let bridge = Target { guid: 11, class: 341, unit_type: unit::OBJECT, ..Target::default() };
    q.units.insert(gate.unit(), gate);
    q.units.insert(bridge.unit(), bridge);
    a3q6::init_hell_gate(&mut q, gate, Some(DURANCE_OF_HATE_3), 30 << 8);
    a3q6::init_mephisto_bridge(&mut q, bridge);
    q.requests.clear();

    // The return-side portal starts open and must leave the Durance gate registered.
    let steppes = Target { guid: 12, ..gate };
    a3q6::init_hell_gate(&mut q, steppes, Some(104), 30 << 8);
    assert_eq!(std::mem::take(&mut q.requests), [Request::SetMode { unit: steppes.unit(), mode: 2 }]);
    super::object_effects::portal_to_act4(&mut q, 0, 0, 104);
    assert_eq!(q.requests, [
        Request::SetMode { unit: gate.unit(), mode: 1 },
        Request::SetMode { unit: bridge.unit(), mode: 2 },
    ]);
    assert!(!q.qget(0, real::ABLE_ACT4, qs::COMPLETED));
}
