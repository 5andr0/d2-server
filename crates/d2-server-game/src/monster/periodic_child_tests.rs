//! Step the installed controllers alone to isolate their seed and child allocations.

use super::*;
use crate::path::CollisionMap;

const CENTER: (i32, i32) = (174, 100);

fn launch(function: i32) -> (Area, u32) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 114, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 75, 60, 50, false));
    map.add_room(RoomGrid::new(150, 75, 24, 50, false));
    map.add_room(RoomGrid::new(174, 75, 25, 50, false));
    map.adjacent = vec![vec![0, 1, 2], vec![1, 0, 2], vec![2, 1, 0]];
    let mut area = Area::with_map(monster_rules(1, [8; 3]), vec![], &game, &[archer_spec()], &[monster], Default::default(), map);
    let rules = &shared().rules;
    let id = rules.missiles.iter().position(|row| row.srv_do_func == function && row.sub_missile[0] >= 0).unwrap();
    let (owner, skill) = match function {
        8 => (1, rules.missiles[id].skill.max(0)),
        10 => (0, 59),
        25 => (0, 234),
        _ => unreachable!(),
    };
    area.st.combat.rules = Some(rules.clone());
    area.st.combat.game_seed.set(Seed::from_initial(7));
    let args = skill_sor::missile_args(id as i32, skill, 1, Some(CENTER), CENTER);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    assert_eq!(area.st.combat.flights[&guid].room, Some(2));
    (area, guid)
}

fn after_offsets() -> Seed {
    let mut seed = Seed::from_initial(CENTER.0 as u32);
    seed.draw();
    seed.draw();
    seed
}

fn check_step(area: &mut Area, guid: u32, expected_seed: Seed, launched: bool) {
    let mut game = area.st.combat.game_seed.read();
    let remaining = area.st.combat.flights[&guid].remaining;
    area.with_ctx(|ctx| ctx.missile_step(guid));
    let controller = &area.st.combat.flights[&guid];
    assert_eq!(controller.remaining, remaining - 1);
    assert_eq!(controller.seed, expected_seed);
    assert_eq!(area.st.combat.missile_counter, guid + u32::from(launched));
    if launched {
        let child = &area.st.combat.flights[&(guid + 1)];
        let row = &shared().rules.missiles[controller.missile];
        assert_eq!(child.missile, row.sub_missile[0] as usize);
        assert_eq!((child.owner, child.skill, child.level), (controller.owner, controller.skill, controller.level));
        assert_eq!(child.seed, game.fork());
    }
    assert_eq!(area.st.combat.game_seed.read(), game);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn owner_registration_precedes_the_roll_but_death_does_not_prevent_it() {
    for function in [10, 25] {
        let (mut area, guid) = launch(function);
        let seed = area.st.combat.flights[&guid].seed.clone();
        area.remove_player(0);
        check_step(&mut area, guid, seed, false);
    }
    let (mut area, guid) = launch(8);
    let seed = area.st.combat.flights[&guid].seed.clone();
    area.free_server_unit(1);
    check_step(&mut area, guid, seed, false);

    let (mut area, guid) = launch(8);
    let seed = area.st.combat.flights[&guid].seed.clone();
    area.st.combat.summon.freed.insert(1);
    check_step(&mut area, guid, seed, false);

    let (mut area, guid) = launch(8);
    area.st.units[1].mode = mode::DEAD;
    check_step(&mut area, guid, after_offsets(), true);
    // The following frame is between intervals.
    let game = area.st.combat.game_seed.read();
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert_eq!(area.st.combat.flights[&guid].seed, after_offsets());
    assert_eq!(area.st.combat.missile_counter, guid + 1);
    assert_eq!(area.st.combat.game_seed.read(), game);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_the_controller_needs_a_room_before_the_draws() {
    let (mut area, guid) = launch(10);
    let seed = area.st.combat.flights[&guid].seed.clone();
    let game = area.st.combat.game_seed.read();
    let row = &shared().rules.missiles[area.st.combat.flights[&guid].missile];
    for room in [None, Some(99)] {
        area.st.combat.flights.get_mut(&guid).unwrap().room = room;
        area.with_ctx(|ctx| ctx.missile_do_before(guid, row));
        assert_eq!(area.st.combat.flights[&guid].seed, seed);
        assert_eq!(area.st.combat.missile_counter, guid);
        assert_eq!(area.st.combat.game_seed.read(), game);
    }
    area.st.combat.flights.get_mut(&guid).unwrap().room = Some(2);
    area.st.units[0].sync_player_room(None);
    check_step(&mut area, guid, after_offsets(), false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn both_room_searches_are_strict_and_choose_their_own_grid() {
    // The first Blizzard shard falls west of the controller into room 1.
    for room in [0, 2] {
        let (mut area, guid) = launch(10);
        area.map_mut().adjacent[room].clear();
        check_step(&mut area, guid, after_offsets(), false);
    }

    // A global lookup sees room 1 first. The controller must check room 3
    // instead, while the owner creates the shard in room 1.
    for blocked in [1, 3] {
        let (mut area, guid) = launch(10);
        let map = area.map_mut();
        map.add_room(RoomGrid::new(150, 75, 24, 50, false));
        map.adjacent[2] = vec![2, 3];
        map.rooms[blocked].cells.fill(4);
        // Isolate placement from the controller's own wall check.
        let row = &shared().rules.missiles[area.st.combat.flights[&guid].missile];
        let mut game = area.st.combat.game_seed.read();
        area.with_ctx(|ctx| ctx.missile_do_before(guid, row));
        assert_eq!(area.st.combat.flights[&guid].seed, after_offsets());
        if blocked == 1 {
            let child = &area.st.combat.flights[&(guid + 1)];
            assert_eq!(child.room, Some(1));
            assert_eq!(child.seed, game.fork());
        } else {
            assert_eq!(area.st.combat.missile_counter, guid);
        }
        assert_eq!(area.st.combat.game_seed.read(), game);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_fissure_rejects_missile_collision() {
    let (mut area, guid) = launch(25);
    check_step(&mut area, guid, after_offsets(), true);

    for function in [8, 10, 25] {
        let (mut area, guid) = launch(function);
        for room in &mut area.map_mut().rooms[1..] {
            room.cells.fill(COLLIDE_MISSILE);
        }
        check_step(&mut area, guid, after_offsets(), function != 25);
    }
}
