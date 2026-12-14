//! Step the controller alone so each child launch and its game draw are observable.

use super::*;
use crate::path::CollisionMap;

const STONES: (i32, i32) = (106, 100);
const TRISTRAM_ROOM: usize = 2;

fn launch() -> (Area, Game, u32) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(1);
    let game = Game { clients: vec![client], ..Default::default() };
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(105, 90, 20, 20, false));
    map.add_room(RoomGrid::new(85, 90, 20, 20, false));
    map.add_room(RoomGrid::new(190, 90, 20, 20, false));
    map.add_room(RoomGrid::new(290, 90, 20, 20, true));
    map.adjacent = vec![vec![0, 1], vec![1, 0], vec![TRISTRAM_ROOM], vec![3]];
    let mut area = Area::with_map(crate::monster::live_tests::fixture_rules(), vec![], &game, &[archer_spec()], &[], Default::default(), map);
    // Scatter at elapsed 2, 4, 6 and 8. The portal coincides with the second scatter.
    let mut rules = CombatRules::default();
    rules.missiles.resize(290, MissileRow::default());
    rules.missiles[288] = MissileRow {
        srv_do_func: 17,
        sub_missile: [289, -1, -1],
        param: [1, 2, 3, 38, 5],
        range: 10,
        ..Default::default()
    };
    rules.missiles[289].range = 2;
    area.st.combat.rules = Some(rules);
    area.st.combat.game_seed.set(Seed::from_initial(7));
    let (guid, room) = area.with_ctx(|ctx| ctx.launch_cairn_stones(0, STONES)).unwrap();
    assert_eq!(room, 0);
    assert!(area.st.combat.extra.portal_rooms.contains(&room));
    (area, game, guid)
}

fn step(area: &mut Area, guid: u32, count: usize) {
    for _ in 0..count {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
}

#[test]
fn departure_and_readmission_leave_the_portal_but_never_rebind_the_sparks() {
    let (mut area, mut game, guid) = launch();
    let seed = area.st.combat.game_seed.read();
    let controller_seed = area.st.combat.flights[&guid].seed.clone();
    area.remove_player(0);
    let old = &area.st.units[0];
    assert_eq!((old.kind, old.client, old.room), (UNIT_PLAYER, None, None));
    step(&mut area, guid, 3);
    assert_eq!(area.st.combat.flights[&guid].seed, controller_seed);
    assert!(area.st.combat.extra.portals.is_empty());
    assert!(area.st.combat.extra.portal_rooms.contains(&0));

    game.clients[0].guid += 1;
    let replacement = area.add_player(&game, &archer_spec(), &[]);
    assert_ne!(replacement, 0);
    step(&mut area, guid, 2);
    assert_eq!(area.st.combat.flights[&guid].seed, controller_seed);
    assert!(!area.st.combat.extra.portal_rooms.contains(&0));
    step(&mut area, guid, 5);
    assert!(!area.st.combat.flights.contains_key(&guid));
    assert_eq!(area.st.combat.extra.portals, [missile_extra::MissilePortal {
        owner: 0, room: 0, at: STONES, level: 38, release_room: true,
    }]);
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), seed);
}

#[test]
fn tristram_travel_skips_only_distant_sparks_and_return_resumes_them() {
    let (mut area, _, guid) = launch();
    let mut seed = area.st.combat.game_seed.read();
    step(&mut area, guid, 5);
    seed.draw();
    seed.draw();
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.flights[&(guid + 1)].room, Some(0));
    assert_eq!(area.st.combat.flights[&(guid + 2)].room, Some(1));
    assert_eq!(area.st.combat.extra.portals.len(), 1);
    area.relocate_player_to_room(0, 200, 100, Some(TRISTRAM_ROOM as u32));
    step(&mut area, guid, 2);
    assert_eq!(area.st.combat.flights[&guid].seed, missile_fns::periodic_random_offsets(STONES.0, 6, 3).0);
    assert_eq!(area.st.combat.missile_counter, guid + 2);
    assert_eq!(area.st.combat.game_seed.read(), seed);

    area.relocate_player_to_room(0, 100, 100, Some(1));
    step(&mut area, guid, 2);
    let spark = &area.st.combat.flights[&(guid + 3)];
    assert_eq!((spark.missile, spark.owner), (289, 0));
    assert_eq!(spark.seed, seed.fork());
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.extra.portals.len(), 1);
}

#[test]
fn each_spark_needs_the_candidate_cell_in_both_room_searches() {
    let (mut area, _, guid) = launch();
    let seed = area.st.combat.game_seed.read();
    // The first cell is in room 0, out of reach from the owner with no neighbors.
    area.map_mut().adjacent[1].clear();
    step(&mut area, guid, 3);
    assert_eq!(area.st.combat.missile_counter, guid);
    // The second is in the owner's own room but outside the controller's list.
    area.map_mut().adjacent[0].clear();
    step(&mut area, guid, 2);
    assert_eq!(area.st.combat.flights[&guid].seed, missile_fns::periodic_random_offsets(STONES.0, 4, 3).0);
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.extra.portals.len(), 1);
}

#[test]
fn roomless_owner_and_blocked_cell_spend_only_the_controllers_draws() {
    let (mut area, _, guid) = launch();
    let seed = area.st.combat.game_seed.read();
    area.st.units[0].sync_player_room(None);
    step(&mut area, guid, 3);
    assert_eq!(area.st.combat.flights[&guid].seed, missile_fns::periodic_random_offsets(STONES.0, 2, 3).0);
    area.st.units[0].sync_player_room(Some(1));
    // At elapsed 4 the spark falls two cells west and one north of the stones.
    area.map_mut().add_width(Some(1), 104, 99, 1, 4);
    step(&mut area, guid, 2);
    assert_eq!(area.st.combat.flights[&guid].seed, missile_fns::periodic_random_offsets(STONES.0, 4, 3).0);
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.extra.portals.len(), 1);
}

#[test]
fn town_retreat_precedes_both_the_spark_and_the_portal() {
    let (mut area, _, guid) = launch();
    step(&mut area, guid, 4);
    area.relocate_player_to_room(0, 300, 100, Some(3));
    let seed = area.st.combat.game_seed.read();
    step(&mut area, guid, 1);
    assert!(matches!(area.st.combat.events.last(), Some(MissileEvent::Retire { why: Retire::Town, guid: id, .. }) if *id == guid));
    assert!(area.st.combat.extra.portals.is_empty());
    assert!(area.st.combat.extra.portal_rooms.contains(&0));
    assert_eq!(area.st.combat.game_seed.read(), seed);
}
