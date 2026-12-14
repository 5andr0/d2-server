use super::*;
use crate::character::live_world::live_quest_view;
use crate::quest::{Args, Spawn, a2q4, ev};
use crate::world::generated::LUT_GHOLEIN;

const ROCKY_WASTE: i32 = 41;
const JERHYN: i32 = 0xc9;

fn set_blocker(q: &mut Quests, room: u32, x: i32, y: i32) {
    let blocker = Target { guid: 0xfffe, class: 0x13e, unit_type: qunit::OBJECT, room: Some(room), x, y, mode: 0 };
    q.units.insert(blocker.unit(), blocker);
    let index = q.find(int::ARCANE).unwrap();
    let data = &mut q.list[index].sp.a2q4;
    data.blocker_spawned = true;
    data.blocker_guid = Some(blocker.guid);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn palace_blocker_survives_room_retirement_and_updates_its_quest_guid() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 15, true, 0);
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    populate_level(&mut world, &mut area, &mut game, LUT_GHOLEIN);
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());

    let marker = world.objects.iter().find(|o| o.class == 0x7a).unwrap().clone();
    let room = marker.room;
    let position = [marker.position[0] - 2, marker.position[1] - 1];
    object_effects::dispatch_event_slot(&mut world, &mut area, &mut game, marker.guid, slot::QUEST_ACTIVATION).unwrap();
    let original = area.quests().unwrap().quest(int::ARCANE).sp.a2q4.blocker_guid.unwrap();
    let blocker = world.object(original).unwrap();
    assert_eq!((blocker.class, blocker.position), (0x13e, position));
    assert!(blocker.resurrect);

    let last = world.rooms.iter().rposition(|r| r.level == LUT_GHOLEIN).unwrap();
    world.swap_active(area.map_mut(), Some(last), None).unwrap();
    let saved = world.save_or_free_objects(area.map_mut(), room, 100).unwrap();
    assert!(saved.contains(&(original, true)));
    world.remove_room_from_act(area.map_mut(), room, 100);
    assert!(world.object(original).is_none());

    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    world.frame = 200;
    world.swap_active(area.map_mut(), None, Some(room)).unwrap();
    world.init_new_rooms(area.map_mut()).unwrap();
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());
    let restored = area.quests().unwrap().quest(int::ARCANE).sp.a2q4.blocker_guid.unwrap();
    assert_ne!(restored, original);
    let blocker = world.object(restored).unwrap();
    assert_eq!((blocker.class, blocker.position, blocker.mode), (0x13e, position, 0));
}

#[derive(Default)]
struct Placement {
    accept: Option<i32>,
    attempts: Vec<Spawn>,
}

impl Seeds for Placement {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        self.attempts.push(spawn.clone());
        let Spawn::MonsterAt { radius, x, y, room, class, mode, .. } = *spawn else { panic!("unexpected placement") };
        (self.accept == Some(radius)).then_some(Target {
            unit_type: qunit::MONSTER, guid: 77, class, mode, room, x: x + if radius == 2 { 3 } else { 0 }, y,
        })
    }
}

#[test]
fn departure_tries_exact_then_wider_once_without_deferred_spawns() {
    for (state, x, accept) in [(1, 90, None), (1, 90, Some(2)), (2, 115, Some(-1))] {
        let mut q = Quests::new(1, false, 0);
        let player = q.add_player(0, 1, 0, u16::MAX, [0; 48]);
        let tombs = q.find(int::TOMBS).unwrap();
        q.list[tombs].not_intro = true;
        q.list[tombs].state = state;
        set_blocker(&mut q, 7, 100, 200);
        let index = q.find(int::ARCANE).unwrap();
        let leave = Args { player: Some(player), old: LUT_GHOLEIN, new: ROCKY_WASTE, ..Default::default() };
        let mut world = Placement { accept, ..Default::default() };
        a2q4::call(&mut q, index, ev::LEVEL_CHANGE, &leave, &mut world);
        let expected = [-1, 2].map(|radius| Spawn::MonsterAt {
            class: JERHYN, room: Some(7), x, y: 197, mode: 1, radius, flags: 0,
        });
        let count = if accept == Some(-1) { 1 } else { 2 };
        assert_eq!(world.attempts, expected[..count]);
        let data = &q.list[index].sp.a2q4;
        assert_eq!(data.should_spawn_jerhyn, accept.is_some());
        assert_eq!(data.jerhyn_coords_stored, accept.is_some());
        let Some(radius) = accept else {
            assert!(q.requests.is_empty());
            assert!(q.unit(qunit::MONSTER, 77).is_none());
            continue;
        };
        assert_eq!((data.jerhyn_x, data.jerhyn_y), (x, 197));
        let jerhyn = q.unit(qunit::MONSTER, 77).unwrap();
        assert_eq!(jerhyn.x, if radius == 2 { x + 3 } else { x });
        assert_eq!(q.requests, [Request::InitFlags { unit: jerhyn.unit() }]);
        q.requests.clear();
        world.attempts.clear();
        a2q4::call(&mut q, index, ev::LEVEL_CHANGE, &leave, &mut world);
        assert!(world.attempts.is_empty() && q.requests.is_empty());
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn wider_departure_keeps_one_live_jerhyn_and_the_searched_home() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 15, true, 0);
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    populate_level(&mut world, &mut area, &mut game, LUT_GHOLEIN);
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());

    // Keep the search clear of monsters but block its first result for exact placement.
    let room = (0..world.town_count)
        .filter(|&r| world.activation.is_allocated(r) && world.population.active(r).is_some())
        .max_by_key(|&r| area.map().rooms[r].width.min(area.map().rooms[r].height))
        .unwrap();
    let grid = &mut area.map_mut().rooms[room];
    let (x, y) = (grid.x0 + grid.width / 2, grid.y0 + grid.height / 2);
    grid.cells.fill(0);
    area.map_mut().add_width(Some(room), x, y, 1, 1);
    let q = area.quests_mut().unwrap();
    let original = q.quest(int::ARCANE).sp.a2q4.jerhyn_monster_guid.unwrap();
    assert!(!crate::quest::a2q6::not_started(q));
    set_blocker(q, room as u32, x + 11, y + 2);
    let waste = world.rooms.iter().position(|r| r.level == ROCKY_WASTE).unwrap();
    object_effects::on_player_entered_area(&mut world, &mut area, &mut game, 0, Some(waste), LUT_GHOLEIN, ROCKY_WASTE, true).unwrap();

    let q = area.quests().unwrap();
    let data = &q.quest(int::ARCANE).sp.a2q4;
    assert!(data.should_spawn_jerhyn && data.jerhyn_coords_stored && !data.jerhyn_ai_active);
    assert_eq!((data.jerhyn_x, data.jerhyn_y), (x, y));
    assert!(q.unit(qunit::MONSTER, original).is_none());
    let mut live = area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == JERHYN);
    let jerhyn = live.next().unwrap();
    assert!(live.next().is_none());
    assert_ne!(jerhyn.pos, (x, y));
    assert!(jerhyn.resurrect);
    let tracked = q.unit(qunit::MONSTER, jerhyn.guid).unwrap();
    assert_eq!((tracked.x, tracked.y), jerhyn.pos);
    assert!(world.population.units.iter().any(|u| u.class == JERHYN && u.guid as u32 == jerhyn.guid && u.resurrect));
}
